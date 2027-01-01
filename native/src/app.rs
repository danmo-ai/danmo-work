//! Native desktop shell for danmo-work.
//!
//! Read-only first slice: it consumes the existing `/api/v1` endpoints, keeps
//! the UI responsive with worker threads, and never mutates product state.

use crate::t;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use danmo_ui::code_view::{CodeView, Language};
use danmo_ui::core::spec;
use danmo_ui::document::DocumentKind;
use danmo_ui::egui::{
    self, Align, Context, Layout, Margin, RichText, ScrollArea, Sense, Stroke, Vec2,
};
use danmo_ui::markdown::MarkdownView;
use danmo_ui::prelude::*;
use danmo_ui::widgets::{Spinner, StatusDot};
use danmo_ui::DEFAULT_THEME;
use danmo_ui::{Command, CommandRegistry};

use crate::api::{
    payload_text, AccessibleDirectoryDto, ActivityDto, AgentDto, Api, AttachmentPayload, EventDto,
    FileChangeDto, FileContentDto, FileNodeDto, GitBranchesDto, GitChangesDto, GitCredentialsDto,
    GitDiffDto, GitFileChangeDto, GitRemotesDto, MemoryDto, ModelDto, ModelProviderDto, PendingDto,
    ProjectDto, SessionDto, SessionUsageDto, TableInfoDto, TableRowDto, TurnDto, UsageRow,
    UsageSummary,
};
use crate::attach::Attachment;
use crate::modules::{self, Module, ModuleCtx, Remote};
use crate::plan::{self, PlanDoc};
use crate::terminal::Terminal;
use crate::trajectory::{self, RowKind, RowState};
use crate::widgets::{
    expert_picker, pending_queue, request_row, skill_picker, Composer, MessageBubble, MessageRole,
    PendingUiAction, RequestKind, RequestOutcome, RequestReply, RequestView, ToolCard, ToolStatus,
};

const TAB_PLAN: usize = 0;
const TAB_FILES: usize = 1;
const TAB_MEMORY: usize = 2;
const TAB_TABLES: usize = 3;
const TAB_CHANGES: usize = 4;
const TAB_TERMINAL: usize = 5;
const TAB_TRAJECTORY: usize = 6;
const TAB_INSPECTOR: usize = 7;
const TAB_BROWSER: usize = 8;

/// While the bundled sidecar is still booting, the first `/sessions` request
/// can race the listener. Retry with a short fixed delay instead of leaving an
/// empty error screen until the user clicks Refresh.
const SESSIONS_STARTUP_RETRY_DELAY: Duration = Duration::from_millis(500);
const SESSIONS_STARTUP_RETRY_ATTEMPTS: u32 = 90;

/// Centre column outer width that keeps the 696pt reading column (744pt
/// container) and the 720pt composer dock at full width. The centre panel adds
/// 20pt of inner horizontal padding to the 744pt container.
const CENTER_PANEL_TARGET_W: f32 = 764.0;
/// Narrowest centre column after dragging (matches opencode-rune's 400pt
/// session floor).
const CENTER_PANEL_MIN_W: f32 = 400.0;
/// Shared right-panel floor. Keeping this independent of the selected tab
/// prevents tab switches from resizing or hiding the panel.
const RIGHT_PANEL_MIN_W: f32 = 480.0;

/// Right-panel (default, min, max) widths for the space left beside the
/// centre column. The centre column keeps its comfortable target width and the
/// right panel takes the remainder, growing with the window instead of the
/// centre (matching opencode-rune's three-column split, adapted to our wider
/// reading container). The caller hides the panel when the row cannot hold
/// both floors, instead of shrinking either pane below its minimum.
fn right_panel_widths(available: f32) -> (f32, f32, f32) {
    let panel_min = RIGHT_PANEL_MIN_W;
    if !available.is_finite() || available <= 0.0 {
        return (panel_min, panel_min, panel_min);
    }
    let max = (available - CENTER_PANEL_MIN_W).max(panel_min);
    let default = (available - CENTER_PANEL_TARGET_W).clamp(panel_min, max);
    (default, panel_min, max)
}

/// Right-panel width that leaves `centre` for the middle column.
///
/// The desired centre is remembered even when the current row cannot hold it:
/// the displayed split clamps to the tab floors, and a later widen restores
/// the centre instead of freezing a squeezed layout.
fn right_panel_width_for_centre(available: f32, centre: f32) -> f32 {
    let (default, min, max) = right_panel_widths(available);
    if !available.is_finite() || available <= 0.0 || !centre.is_finite() || centre <= 0.0 {
        return default;
    }
    (available - centre).clamp(min, max)
}

fn set_right_panel_width(ctx: &egui::Context, id: egui::Id, width: f32) {
    let Some(state) = egui::PanelState::load(ctx, id) else {
        return;
    };
    if (state.outer_rect.width() - width).abs() <= 0.5 {
        return;
    }
    let mut rect = state.outer_rect;
    rect.set_width(width);
    ctx.data_mut(|data| {
        data.insert_persisted(id, egui::PanelState { outer_rect: rect });
    });
}

fn panel_floor() -> f32 {
    RIGHT_PANEL_MIN_W
}

/// Sidebar action row. Same 28pt `ListRow` rhythm as the demo navigation.
fn rail_action_row(
    ui: &mut egui::Ui,
    _theme: &Theme,
    icon: Icon,
    label: &str,
    active: bool,
) -> egui::Response {
    let response = ListRow::new(label)
        .icon(icon)
        .sidebar(true)
        .selected(active)
        .show(ui);
    // ListRow announces a list item; the rail actions are buttons, and the
    // smoke tests look them up by that role.
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::Button,
            ui.is_enabled(),
            active,
            label.to_owned(),
        )
    });
    response
}

/// Stable popup id for the session usage popover.
const USAGE_POPUP_ID: &str = "native-session-usage-popover";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ProviderStage {
    #[default]
    Catalog,
    Connect,
    Models,
}

/// Reference desktop zoom levels, as whole percentages.
const ZOOM_OPTIONS: [(u32, &str); 11] = [
    (50, "50%"),
    (67, "67%"),
    (75, "75%"),
    (80, "80%"),
    (90, "90%"),
    (100, "100%"),
    (110, "110%"),
    (125, "125%"),
    (150, "150%"),
    (175, "175%"),
    (200, "200%"),
];

/// File metadata shown in the document header (size + modification time).
#[derive(Clone, Copy, Default)]
struct FileMeta {
    size: i64,
    modified: i64,
}

/// A pending exit from a dirty document, awaiting the user's choice.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FileExitAction {
    /// Switch the mode segment back to preview.
    ToPreview,
    /// Close the file pane.
    Close,
}

enum FilePreview {
    Markdown {
        preview: Box<MarkdownView>,
        source: Box<CodeView>,
        show_source: bool,
    },
    Code {
        view: Box<CodeView>,
        kind: DocumentKind,
    },
    Text(Box<CodeView>),
    Image(Box<ImageView>),
    Pdf(Box<PdfView>),
    Word(Box<WordView>),
    Sheet(Box<SheetView>),
    Slides(Box<SlidesView>),
    Error(String),
    Binary,
}

impl FilePreview {
    fn kind(&self) -> DocumentKind {
        match self {
            Self::Markdown { .. } => DocumentKind::Markdown,
            Self::Code { kind, .. } => kind.clone(),
            Self::Text(_) => DocumentKind::Other,
            Self::Image(_) => DocumentKind::Image {
                mime: "image/*".to_owned(),
            },
            Self::Pdf(_) => DocumentKind::Pdf,
            Self::Word(_) => DocumentKind::Word,
            Self::Sheet(_) => DocumentKind::Sheet,
            Self::Slides(_) => DocumentKind::Slides,
            Self::Error(_) | Self::Binary => DocumentKind::Other,
        }
    }

    /// A short document-scale caption for the header (pages / sheets / slides).
    fn scale_label(&self) -> Option<String> {
        match self {
            Self::Pdf(view) => Some(format!("{} 页", view.page_count())),
            Self::Word(view) => Some(format!("{} 页", view.page_count())),
            Self::Sheet(view) => Some(format!("{} 个工作表", view.workbook().sheet_count())),
            Self::Slides(view) => Some(format!("{} 页幻灯片", view.presentation().slide_count())),
            _ => None,
        }
    }

    fn editable_text(&self) -> bool {
        matches!(
            self,
            Self::Markdown { .. } | Self::Code { .. } | Self::Text(_)
        )
    }

    /// Whether a raw-source editor is active in this preview.
    fn is_editing(&self) -> bool {
        match self {
            Self::Markdown { source, .. } => source.is_editing(),
            Self::Code { view, .. } => view.is_editing(),
            Self::Text(view) => view.is_editing(),
            _ => false,
        }
    }

    /// Enter raw-source editing; markdown editing switches to source view.
    fn begin_edit(&mut self) -> bool {
        match self {
            Self::Markdown {
                source,
                show_source,
                ..
            } => {
                *show_source = true;
                source.begin_edit();
                true
            }
            Self::Code { view, .. } => {
                view.begin_edit();
                true
            }
            Self::Text(view) => {
                view.begin_edit();
                true
            }
            _ => false,
        }
    }

    fn cancel_edit(&mut self) {
        match self {
            Self::Markdown { source, .. } => source.cancel_edit(),
            Self::Code { view, .. } => view.cancel_edit(),
            Self::Text(view) => view.cancel_edit(),
            _ => {}
        }
    }

    /// Commit the active edit and return the new raw source text.
    fn commit_edit(&mut self) -> Option<String> {
        match self {
            Self::Markdown { source, .. } => Some(source.commit_edit()),
            Self::Code { view, .. } => Some(view.commit_edit()),
            Self::Text(view) => Some(view.commit_edit()),
            _ => None,
        }
    }

    fn is_office(&self) -> bool {
        matches!(self, Self::Word(_) | Self::Sheet(_) | Self::Slides(_))
    }

    fn office_read_only(&self) -> bool {
        match self {
            Self::Word(view) => view.is_read_only(),
            Self::Sheet(view) => view.is_read_only(),
            Self::Slides(view) => view.is_read_only(),
            _ => false,
        }
    }

    fn set_office_read_only(&mut self, read_only: bool) {
        match self {
            Self::Word(view) => view.set_read_only(read_only),
            Self::Sheet(view) => view.set_read_only(read_only),
            Self::Slides(view) => view.set_read_only(read_only),
            _ => {}
        }
    }

    fn office_dirty(&self) -> bool {
        match self {
            Self::Word(view) => view.is_dirty(),
            Self::Sheet(view) => view.is_dirty(),
            Self::Slides(view) => view.is_dirty(),
            _ => false,
        }
    }

    fn office_save_data_url(&self) -> Option<Result<String, String>> {
        let bytes = match self {
            Self::Word(view) => view.save_bytes().map_err(|error| error.to_string()),
            Self::Sheet(view) => view.save_bytes().map_err(|error| error.to_string()),
            Self::Slides(view) => view.save_bytes().map_err(|error| error.to_string()),
            _ => return None,
        };
        Some(bytes.map(|bytes| office_data_url(&bytes)))
    }

    fn mark_office_clean(&mut self) {
        match self {
            Self::Word(view) => view.mark_clean(),
            Self::Sheet(view) => view.mark_clean(),
            Self::Slides(view) => view.mark_clean(),
            _ => {}
        }
    }

    fn can_copy_content(&self) -> bool {
        matches!(
            self,
            Self::Markdown { .. }
                | Self::Code { .. }
                | Self::Text(_)
                | Self::Pdf(_)
                | Self::Word(_)
                | Self::Sheet(_)
                | Self::Slides(_)
        )
    }

    /// The text the file panel's copy button writes to the clipboard.
    fn copy_content(&self) -> Option<String> {
        match self {
            Self::Markdown {
                preview,
                source,
                show_source,
            } => {
                if *show_source {
                    source
                        .selected_text()
                        .filter(|text| !text.is_empty())
                        .or_else(|| Some(source.source()))
                } else {
                    preview
                        .selected_text()
                        .or_else(|| Some(preview.source().to_owned()))
                }
            }
            Self::Code { view, .. } | Self::Text(view) => view
                .selected_text()
                .filter(|text| !text.is_empty())
                .or_else(|| Some(view.source())),
            Self::Pdf(view) => Some(view.page_text(view.current_page()).plain_text()),
            Self::Word(view) => Some(view.document().plain_text()),
            Self::Sheet(view) => {
                let selected = view.selected_text();
                if !selected.trim().is_empty() {
                    Some(selected)
                } else {
                    view.workbook()
                        .sheet(view.active_sheet())
                        .map(|sheet| sheet.plain_text())
                }
            }
            Self::Slides(view) => view
                .presentation()
                .slide(view.current_slide())
                .map(|slide| slide.plain_text()),
            _ => None,
        }
    }
}

fn office_data_url(bytes: &[u8]) -> String {
    format!(
        "data:application/octet-stream;base64,{}",
        crate::attach::encode_base64(bytes)
    )
}

enum DeleteTarget {
    Project { id: String, name: String },
    Session { id: String, title: String },
}

enum ChangesUiAction {
    Refresh,
    Open { path: String, staged: bool },
    Back,
    Stage { path: String, staged: bool },
    StageAll { stage: bool },
    CopyPath { path: String },
    Checkout { branch: String },
    Commit { message: String },
}

#[derive(Clone, Debug)]
struct WorkspaceRootMention {
    token: String,
    path: String,
    access: String,
    description: String,
}

#[derive(Clone)]
enum FileTreeLine {
    Node {
        node: FileNodeDto,
        depth: usize,
    },
    Loading {
        depth: usize,
    },
    Error {
        path: String,
        error: String,
        depth: usize,
    },
    Empty {
        depth: usize,
    },
}

enum FileUiAction {
    SwitchRoot(String),
    OpenDir(String),
    OpenFile(String),
    RetryDir(String),
    CollapseAll,
    Refresh,
}

enum Loaded {
    Environment(crate::api::EnvironmentStatusDto),
    Sessions {
        sessions: Vec<SessionDto>,
        projects: Vec<ProjectDto>,
        activity: Vec<ActivityDto>,
        agents: Vec<AgentDto>,
        models: Vec<ModelDto>,
    },
    SessionsFailed(String),
    Session {
        id: String,
        turns: Vec<TurnDto>,
        pending: Vec<PendingDto>,
        events: Vec<EventDto>,
    },
    Turns {
        id: String,
        turns: Vec<TurnDto>,
        pending: Vec<PendingDto>,
    },
    Event {
        id: String,
        generation: u64,
        event: EventDto,
    },
    Pending {
        pending: Vec<PendingDto>,
    },
    PendingFailed {
        error: String,
        restore: Option<String>,
    },
    Files {
        project_id: String,
        path: String,
        nodes: Vec<FileNodeDto>,
    },
    FileContent {
        project_id: String,
        path: String,
        content: FileContentDto,
    },
    FilesFailed {
        project_id: String,
        path: String,
        error: String,
    },
    FileReload {
        path: String,
    },
    OfficeSaved {
        path: String,
        ok: bool,
        message: String,
    },
    TableRows {
        rows: Vec<TableRowDto>,
    },
    AiDiff {
        path: String,
        diff: GitDiffDto,
    },
    GitRemotes {
        remotes: GitRemotesDto,
    },
    GitCreds {
        creds: GitCredentialsDto,
    },
    SidebarChanged {
        message: String,
    },
    SidebarFailed {
        id: String,
        error: String,
    },
    Changes {
        project_id: String,
        changes: GitChangesDto,
    },
    Diff {
        project_id: String,
        path: String,
        staged: bool,
        diff: GitDiffDto,
    },
    ChangesFailed {
        error: String,
    },
    Created {
        session: SessionDto,
    },
    Forked {
        source: String,
        result: Result<SessionDto, String>,
    },
    ProjectCreated {
        project: ProjectDto,
    },
    ProjectFailed {
        error: String,
    },
    Toast {
        success: bool,
        message: String,
    },
    Settings {
        configs: Vec<ModelProviderDto>,
        secret_storage: Option<crate::api::SecretStorageStatusDto>,
    },
    ModelCatalog {
        catalog: Vec<crate::api::CatalogProviderDto>,
    },
    ProviderModels {
        config_id: String,
        models: Vec<crate::api::ProviderModelDto>,
        base_url: String,
    },
    ProviderRefreshDone {
        config_id: String,
        error: Option<String>,
    },
    ProviderConnected {
        id: String,
        models: Vec<crate::api::ProviderModelDto>,
        base_url: String,
        configs: Vec<ModelProviderDto>,
    },
    ProviderSaved {
        id: String,
        configs: Vec<ModelProviderDto>,
    },
    ProviderActionFailed {
        id: String,
        error: String,
    },
    RuntimeDownloadDone,
    SearchSaveDone {
        result: Result<(), String>,
        saved_key: String,
    },
    RuntimeSaveDone {
        result: Result<serde_json::Value, String>,
    },
    SettingsFailed {
        error: String,
    },
    CreateFailed {
        text: String,
        error: String,
    },
    StreamEnded {
        id: String,
        generation: u64,
    },
    ApprovalDone {
        id: String,
        approved: bool,
        scope: String,
    },
    AskDone {
        id: String,
        answer: String,
    },
    ActionFailed {
        id: String,
        error: String,
    },
    Sent,
    SendFailed {
        text: String,
        error: String,
    },
    UpdateChecked(Result<Option<crate::updater::Update>, String>),
    UpdateFailed(String),
    Error(String),
}

#[derive(Default)]
struct TimelineCache {
    session: Option<String>,
    seq: i64,
    event_len: usize,
    groups: Vec<(String, Vec<EventDto>)>,
    latest_tool: HashMap<String, i64>,
    child_links: HashMap<String, String>,
}

pub struct NativeApp {
    ctx: Context,
    api: Api,
    tx: Sender<Loaded>,
    rx: Receiver<Loaded>,
    sessions: Vec<SessionDto>,
    projects: Vec<ProjectDto>,
    activity: HashMap<String, ActivityDto>,
    agents: Vec<AgentDto>,
    models: Vec<ModelDto>,
    compose_open: bool,
    compose_project: Option<String>,
    compose_agent: String,
    compose_model: String,
    compose_busy: bool,
    send_agent: String,
    send_model: String,
    drill_stack: Vec<String>,
    provider_delete: Option<String>,
    provider_open: bool,
    provider_edit: Option<String>,
    search_cfg: Remote<crate::api::SearchConfigDto>,
    search_form: crate::api::SearchConfigDto,
    search_existing_key: String,
    app_cfg: Remote<serde_json::Value>,
    provider_catalog: Vec<crate::api::CatalogProviderDto>,
    runtime_json: serde_json::Value,
    runtime_loaded: bool,
    runtime_status: Remote<serde_json::Value>,
    runtime_downloading: Option<String>,
    runtime_custom_image: bool,
    channels_module: crate::settings::channels::ChannelsModule,
    market_module: crate::settings::market::MarketModule,
    provider_form: (String, String, String, String),
    provider_stage: ProviderStage,
    provider_config_id: String,
    provider_auth_busy: bool,
    provider_error: Option<String>,
    provider_models: Vec<crate::api::ProviderModelDto>,
    provider_search: String,
    provider_model_filter: String,
    provider_suggested_base_url: String,
    provider_existing_key: String,
    provider_models_busy: bool,
    provider_model_input: String,
    provider_refreshing: Option<String>,
    model_busy: HashSet<String>,
    traj_filter: String,
    traj_fold_tools: bool,
    traj_zoom: f32,
    traj_expanded: HashSet<i64>,
    sidebar_filter: String,
    rail_collapsed: bool,
    /// Collapse clicks land after the rail is drawn, so the toggle applies
    /// before the next layout instead of fighting this frame's rail state.
    rail_toggle_requested: bool,
    /// User reopened the rail while the window was too narrow to dock it.
    rail_keep_open: bool,
    /// User reopened the right panel while the row was too narrow for both floors.
    panel_keep_open: bool,
    module: Module,
    modules: modules::Modules,
    settings_tab: usize,
    settings_loading: bool,
    settings_loaded: bool,
    settings_error: Option<String>,
    search_saving: bool,
    runtime_saving: bool,
    model_providers: Vec<ModelProviderDto>,
    model_secret_storage: Option<crate::api::SecretStorageStatusDto>,
    session_usage: Remote<SessionUsageDto>,
    file_changes: Remote<Vec<FileChangeDto>>,
    turn_busy: bool,
    memories: Remote<Vec<MemoryDto>>,
    tables: Remote<Vec<TableInfoDto>>,
    table_rows: Remote<Vec<TableRowDto>>,
    table_selected: Option<TableInfoDto>,
    row_editor: Option<(TableInfoDto, String, String)>,
    row_delete: Option<(TableInfoDto, String)>,
    tables_filter: String,
    table_filter: String,
    table_sort: Option<(usize, bool)>,
    table_row_selected: Option<usize>,
    table_selected_key: Option<String>,
    row_error: Option<String>,
    ai_diff: Option<(String, GitDiffDto)>,
    terminal: Terminal,
    terminal_demo_seeded: bool,
    terminal_find: String,
    terminal_find_open: bool,
    terminal_find_active: usize,
    terminal_scroll_to: Option<usize>,
    terminal_bound: bool,
    browser_live: crate::browser_live::BrowserLive,
    browser_window: bool,
    browser_frame: Option<danmo_ui::image::FrameView>,
    browser_frame_seq: u64,
    computer_window: bool,
    composer_card_rect: egui::Rect,
    computer_web: Option<danmo_webview::WebViewPanel>,
    computer_url: String,
    env_status: Option<crate::api::EnvironmentStatusDto>,
    env_poll_at: Option<std::time::Instant>,
    prefs_saved: crate::prefs::Prefs,
    prefs_loaded: bool,
    attach_thumbs: HashMap<String, egui::TextureHandle>,
    summon_experts: HashSet<String>,
    summon_skills: Vec<String>,
    process_fold: HashSet<String>,
    thinking_open: HashSet<i64>,
    system_event_open: HashSet<i64>,
    timeline_cache: TimelineCache,
    timeline_follow: bool,
    timeline_scroll_to_bottom: bool,
    tabs: Vec<String>,
    effort: String,
    plan_mode: bool,
    /// Composer status chips and the whole footer stay collapsed until opened.
    composer_details_open: bool,
    /// Details visibility to restore when leaving a new-session compose.
    composer_details_restore: Option<bool>,
    show_experts: bool,
    show_skills: bool,
    skill_query: String,
    expert_query: String,
    show_all_requests: bool,
    session_rename: Option<(String, String)>,
    skills: Remote<Vec<crate::modules::dto::Skill>>,
    memory_confirm: Option<String>,
    attachments: Vec<Attachment>,
    attach_open: bool,
    attach_path: String,
    attach_error: Option<String>,
    expanded_projects: HashSet<String>,
    expanded_sessions: HashSet<String>,
    selected: Option<String>,
    turns: Vec<TurnDto>,
    events: Vec<EventDto>,
    pending: Vec<PendingDto>,
    pending_busy: HashSet<String>,
    pending_edit: Option<(String, String)>,
    files: Vec<FileNodeDto>,
    file_dirs: HashMap<String, Vec<FileNodeDto>>,
    files_expanded: HashSet<String>,
    files_dir_loading: HashSet<String>,
    files_dir_errors: HashMap<String, String>,
    files_path: String,
    files_filter: String,
    files_loading: bool,
    files_error: Option<String>,
    files_reveal_pending: bool,
    file_selected: Option<String>,
    file_preview: Option<FilePreview>,
    file_loading: bool,
    file_error: Option<String>,
    file_meta: FileMeta,
    file_exit_confirm: Option<FileExitAction>,
    files_tree_width: f32,
    file_raw: String,
    changes: Option<GitChangesDto>,
    git_branches: Remote<GitBranchesDto>,
    git_remotes: Remote<GitRemotesDto>,
    git_creds: Remote<GitCredentialsDto>,
    remote_open: bool,
    remote_form: (String, String),
    cred_open: bool,
    cred_form: (String, String, String),
    cred_delete: Option<String>,
    ai_hunks: Vec<bool>,
    commit_open: bool,
    commit_message: String,
    changes_loading: bool,
    changes_error: Option<String>,
    diff: Option<GitDiffDto>,
    diff_view: Option<DiffView>,
    diff_target: Option<(String, bool)>,
    changes_filter: String,
    project_open: bool,
    project_name: String,
    project_directory: String,
    project_accessible_directories: Vec<AccessibleDirectoryDto>,
    project_busy: bool,
    rename_target: Option<String>,
    rename_name: String,
    rename_open: bool,
    delete_target: Option<DeleteTarget>,
    delete_open: bool,
    sidebar_busy: HashSet<String>,
    draft: String,
    loading_sessions: bool,
    loading_session: bool,
    error: Option<String>,
    composer_height: f32,
    theme_id: &'static str,
    theme_dark: bool,
    /// `system` / `light` / `dark`, persisted in `native-ui.json`.
    theme_scheme: crate::prefs::ColorScheme,
    /// Shared style last installed into `ctx`; avoids re-applying every frame.
    theme_applied: Option<(&'static str, bool)>,
    zoom_percent: u32,
    reduce_motion: crate::prefs::ReduceMotion,
    /// Translucent left rail when the platform provides a window material.
    sidebar_material: bool,
    material: Option<crate::material::NativeMaterial>,
    material_dark: Option<bool>,
    inspector_open: bool,
    /// The right panel fills the centre + right row (left rail stays visible).
    right_maximized: bool,
    right_tab: usize,
    right_tabs: Vec<usize>,
    /// Dragged centre-column width shared by every right-panel tab.
    /// `None` keeps the 764pt reading target.
    centre_width: Option<f32>,
    web: Option<danmo_webview::WebViewPanel>,
    embedded_views: Option<eframe::EmbeddedViews>,
    palette: CommandPaletteState,
    commands: CommandRegistry,
    toasts: ToastHost,
    network: bool,
    auto_poll: bool,
    stream_alive: bool,
    stream_generation: u64,
    last_stream_retry: Instant,
    sessions_retry_at: Option<Instant>,
    sessions_retry_count: u32,
    cancel: Option<Arc<AtomicBool>>,
    last_seq: i64,
    sending: bool,
    decided_approvals: HashSet<String>,
    approval_results: HashMap<String, (bool, String)>,
    answered_asks: HashSet<String>,
    dismissed_asks: HashSet<String>,
    had_pending: bool,
    refocus_composer: bool,
    sidebar_keyboard_nav: bool,
    sidebar_keep_focus: bool,
    sidebar_search_id: Option<egui::Id>,
    slash_dismissed: Option<String>,
    root_mention_dismissed: Option<String>,
    popup_open_last_frame: bool,
    answers: HashMap<String, String>,
    busy_actions: HashSet<String>,
    update: crate::updater::State,
}

enum UiAction {
    Drill {
        turn_id: String,
    },
    /// Show a file a tool touched in the Files panel.
    OpenFile {
        path: String,
    },
    DownloadTurn {
        turn_id: String,
    },
    Approval {
        id: String,
        approved: bool,
        scope: String,
    },
    Ask {
        id: String,
        answer: String,
    },
    DismissAsk {
        id: String,
    },
}

impl NativeApp {
    pub fn new(ctx: &Context) -> Self {
        let mut app = Self::new_headless(ctx);
        app.network = true;
        app.auto_poll = true;
        app.refresh_sessions();
        // Release builds check once on launch; dev builds only on demand
        // (their version is not a release, so an "update" is always offered).
        if !cfg!(debug_assertions) {
            app.check_updates();
        }
        app
    }

    /// The running app: attaches the platform window material when there is one.
    pub fn with_window(cc: &eframe::CreationContext<'_>) -> Self {
        let mut app = Self::new(&cc.egui_ctx);
        app.attach_material(cc);
        app
    }

    fn attach_material(&mut self, cc: &eframe::CreationContext<'_>) {
        self.material = crate::material::NativeMaterial::attach(cc, self.theme_dark);
    }

    /// Whether the left rail shows the window material this frame.
    fn rail_material_active(&self) -> bool {
        self.material.is_some() && self.sidebar_material && !crate::material::reduce_transparency()
    }

    /// Keep the native material in step with the appearance.
    fn sync_material(&mut self, ctx: &Context) {
        let Some(material) = &mut self.material else {
            return;
        };
        if self.material_dark == Some(self.theme_dark) {
            return;
        }
        self.material_dark = Some(self.theme_dark);
        let theme = if self.theme_scheme == crate::prefs::ColorScheme::System {
            egui::SystemTheme::SystemDefault
        } else if self.theme_dark {
            egui::SystemTheme::Dark
        } else {
            egui::SystemTheme::Light
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(theme));
        material.set_dark(self.theme_dark);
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
            projects: Vec::new(),
            activity: HashMap::new(),
            agents: Vec::new(),
            models: Vec::new(),
            compose_open: false,
            compose_project: None,
            compose_agent: String::new(),
            compose_model: String::new(),
            compose_busy: false,
            send_agent: String::new(),
            send_model: String::new(),
            drill_stack: Vec::new(),
            provider_delete: None,
            provider_open: false,
            provider_edit: None,
            search_cfg: Remote::new(),
            search_form: crate::api::SearchConfigDto::default(),
            search_existing_key: String::new(),
            app_cfg: Remote::new(),
            provider_catalog: Vec::new(),
            runtime_json: serde_json::Value::Null,
            runtime_loaded: false,
            runtime_status: Remote::new(),
            runtime_downloading: None,
            runtime_custom_image: false,
            channels_module: crate::settings::channels::ChannelsModule::default(),
            market_module: crate::settings::market::MarketModule::default(),
            provider_form: (
                "openai".to_owned(),
                String::new(),
                String::new(),
                String::new(),
            ),
            provider_stage: ProviderStage::Catalog,
            provider_config_id: String::new(),
            provider_auth_busy: false,
            provider_error: None,
            provider_models: Vec::new(),
            provider_search: String::new(),
            provider_model_filter: String::new(),
            provider_suggested_base_url: String::new(),
            provider_existing_key: String::new(),
            provider_models_busy: false,
            provider_model_input: String::new(),
            provider_refreshing: None,
            model_busy: HashSet::new(),
            traj_filter: String::new(),
            traj_fold_tools: false,
            traj_zoom: 1.0,
            traj_expanded: HashSet::new(),
            sidebar_filter: String::new(),
            rail_collapsed: false,
            rail_toggle_requested: false,
            rail_keep_open: false,
            panel_keep_open: false,
            module: Module::Sessions,
            modules: modules::Modules::default(),
            settings_tab: 0,
            settings_loading: false,
            settings_loaded: false,
            settings_error: None,
            search_saving: false,
            runtime_saving: false,
            model_providers: Vec::new(),
            model_secret_storage: None,
            session_usage: Remote::new(),
            file_changes: Remote::new(),
            turn_busy: false,
            memories: Remote::new(),
            tables: Remote::new(),
            table_rows: Remote::new(),
            table_selected: None,
            row_editor: None,
            row_delete: None,
            tables_filter: String::new(),
            table_filter: String::new(),
            table_sort: None,
            table_row_selected: None,
            table_selected_key: None,
            row_error: None,
            ai_diff: None,
            terminal: Terminal::new(),
            terminal_demo_seeded: false,
            terminal_find: String::new(),
            terminal_find_open: false,
            terminal_find_active: 0,
            terminal_scroll_to: None,
            terminal_bound: false,
            browser_live: crate::browser_live::BrowserLive::new(),
            browser_window: false,
            browser_frame: None,
            browser_frame_seq: 0,
            computer_window: false,
            composer_card_rect: egui::Rect::ZERO,
            computer_web: None,
            computer_url: String::new(),
            env_status: None,
            env_poll_at: None,
            prefs_saved: crate::prefs::Prefs::default(),
            prefs_loaded: false,
            attach_thumbs: HashMap::new(),
            summon_experts: HashSet::new(),
            summon_skills: Vec::new(),
            process_fold: HashSet::new(),
            thinking_open: HashSet::new(),
            system_event_open: HashSet::new(),
            timeline_cache: TimelineCache::default(),
            timeline_follow: false,
            timeline_scroll_to_bottom: false,
            tabs: Vec::new(),
            effort: "off".to_owned(),
            plan_mode: false,
            composer_details_open: false,
            composer_details_restore: None,
            show_experts: false,
            show_skills: false,
            skill_query: String::new(),
            expert_query: String::new(),
            show_all_requests: false,
            session_rename: None,
            skills: Remote::new(),
            memory_confirm: None,
            attachments: Vec::new(),
            attach_open: false,
            attach_path: String::new(),
            attach_error: None,
            expanded_projects: HashSet::new(),
            expanded_sessions: HashSet::new(),
            selected: None,
            turns: Vec::new(),
            events: Vec::new(),
            pending: Vec::new(),
            pending_busy: HashSet::new(),
            pending_edit: None,
            files: Vec::new(),
            file_dirs: HashMap::new(),
            files_expanded: HashSet::new(),
            files_dir_loading: HashSet::new(),
            files_dir_errors: HashMap::new(),
            files_path: String::new(),
            files_filter: String::new(),
            files_loading: false,
            files_error: None,
            files_reveal_pending: false,
            file_selected: None,
            file_preview: None,
            file_loading: false,
            file_error: None,
            file_meta: FileMeta::default(),
            file_exit_confirm: None,
            files_tree_width: 220.0,
            file_raw: String::new(),
            changes: None,
            git_branches: Remote::new(),
            git_remotes: Remote::new(),
            git_creds: Remote::new(),
            remote_open: false,
            remote_form: (String::new(), String::new()),
            cred_open: false,
            cred_form: (String::new(), String::new(), String::new()),
            cred_delete: None,
            ai_hunks: Vec::new(),
            commit_open: false,
            commit_message: String::new(),
            changes_loading: false,
            changes_error: None,
            diff: None,
            diff_view: None,
            diff_target: None,
            changes_filter: String::new(),
            project_open: false,
            project_name: String::new(),
            project_directory: String::new(),
            project_accessible_directories: Vec::new(),
            project_busy: false,
            rename_target: None,
            rename_name: String::new(),
            rename_open: false,
            delete_target: None,
            delete_open: false,
            sidebar_busy: HashSet::new(),
            draft: String::new(),
            loading_sessions: false,
            loading_session: false,
            error: None,
            composer_height: 220.0,
            theme_id: "system-blue",
            theme_dark: true,
            theme_scheme: crate::prefs::ColorScheme::System,
            theme_applied: None,
            zoom_percent: 100,
            reduce_motion: crate::prefs::ReduceMotion::System,
            sidebar_material: true,
            material: None,
            material_dark: None,
            inspector_open: true,
            right_maximized: false,
            right_tab: TAB_PLAN,
            right_tabs: vec![TAB_PLAN],
            centre_width: None,
            web: None,
            embedded_views: None,
            palette: CommandPaletteState::new(),
            commands: CommandRegistry::new(),
            toasts: ToastHost::new(),
            network: false,
            auto_poll: false,
            stream_alive: false,
            stream_generation: 0,
            last_stream_retry: Instant::now(),
            sessions_retry_at: None,
            sessions_retry_count: 0,
            cancel: None,
            last_seq: 0,
            sending: false,
            decided_approvals: HashSet::new(),
            approval_results: HashMap::new(),
            answered_asks: HashSet::new(),
            dismissed_asks: HashSet::new(),
            had_pending: false,
            refocus_composer: false,
            sidebar_keyboard_nav: false,
            sidebar_keep_focus: false,
            sidebar_search_id: None,
            slash_dismissed: None,
            root_mention_dismissed: None,
            popup_open_last_frame: false,
            answers: HashMap::new(),
            busy_actions: HashSet::new(),
            update: crate::updater::State::default(),
        };
        app.build_commands();
        app
    }

    /// Preview/test seam: append a stream event to the offline demo session.
    pub fn seed_demo_event(&mut self, event: crate::api::EventDto) {
        self.events.push(event);
    }

    /// Preview/test seam: switch the offline demo between dark and light
    /// graphite-blue so visual previews can cover both appearances.
    pub fn seed_demo_theme(&mut self, dark: bool) {
        self.theme_scheme = if dark {
            crate::prefs::ColorScheme::Dark
        } else {
            crate::prefs::ColorScheme::Light
        };
        self.set_theme(DEFAULT_THEME, dark);
    }

    /// Preview/test seam: settle the offline demo's live turn so idle states
    /// (like the Plan panel's Execute action) can be rendered directly.
    pub fn seed_demo_idle(&mut self) {
        if let Some(id) = self.selected.clone() {
            if let Some(session) = self.sessions.iter_mut().find(|session| session.id == id) {
                session.status = "idle".to_owned();
            }
            self.activity.remove(&id);
            for turn in &mut self.turns {
                if turn.status == "running" {
                    turn.status = "cancelled".to_owned();
                }
            }
        }
    }

    /// Seeded state for previews and interaction tests (no network).
    pub fn demo(ctx: &Context) -> Self {
        let mut app = Self::new_headless(ctx);
        app.sessions = vec![
            SessionDto {
                id: "demo-1".to_owned(),
                title: "重构方案讨论".to_owned(),
                project_id: Some("proj-demo".to_owned()),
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
                project_id: Some("proj-novel".to_owned()),
                model_id: Some("gpt-5.2".to_owned()),
                status: "completed".to_owned(),
                content: "多栏与竖排语料".to_owned(),
                updated_at: Some("2026-12-07T18:20:00Z".to_owned()),
                ..Default::default()
            },
            SessionDto {
                id: "demo-4".to_owned(),
                title: "浏览器回归".to_owned(),
                project_id: Some("proj-demo".to_owned()),
                model_id: Some("deepseek/deepseek-flash/high".to_owned()),
                status: "active".to_owned(),
                content: "UI 回归记录".to_owned(),
                updated_at: Some("2026-12-05T10:00:00Z".to_owned()),
                ..Default::default()
            },
            SessionDto {
                id: "demo-3".to_owned(),
                title: "Provider 目录".to_owned(),
                model_id: Some("gemini-3-pro".to_owned()),
                status: "active".to_owned(),
                content: "缓存与离线占位".to_owned(),
                updated_at: Some("2026-12-06T09:10:00Z".to_owned()),
                ..Default::default()
            },
        ];
        app.projects = vec![
            ProjectDto {
                id: "proj-demo".to_owned(),
                name: "danmo-work".to_owned(),
                directory: "/Users/nil.luo/Workspace/coding/danmo-work".to_owned(),
                accessible_directories: vec![AccessibleDirectoryDto {
                    id: "demo-docs".to_owned(),
                    alias: "docs".to_owned(),
                    path: "/Users/nil.luo/Workspace/coding/docs".to_owned(),
                    description: "共享参考资料".to_owned(),
                    access: "read_only".to_owned(),
                }],
                created_at: None,
            },
            ProjectDto {
                id: "proj-novel".to_owned(),
                name: "Danmo Novel".to_owned(),
                directory: "/Users/nil.luo/Workspace/coding/danmo-novel".to_owned(),
                created_at: None,
                ..Default::default()
            },
        ];
        app.agents = vec![
            AgentDto {
                id: "team".to_owned(),
                name: "Team Lead".to_owned(),
                description: "编排与实现".to_owned(),
                mode: "primary".to_owned(),
                can_delegate: true,
                builtin: true,
                source: "builtin".to_owned(),
                ..Default::default()
            },
            AgentDto {
                id: "reviewer".to_owned(),
                name: "Reviewer".to_owned(),
                description: "代码审查".to_owned(),
                mode: "subagent".to_owned(),
                builtin: true,
                source: "builtin".to_owned(),
                ..Default::default()
            },
        ];
        app.env_status = Some(crate::api::EnvironmentStatusDto {
            profile: "desktop".to_owned(),
            novnc_url: "http://127.0.0.1:6080/vnc.html".to_owned(),
            desktop_width: 1280,
            desktop_height: 800,
            ..Default::default()
        });
        app.models = vec![
            ModelDto {
                id: "claude-sonnet-4.6".to_owned(),
                name: "claude-sonnet-4.6".to_owned(),
                available_efforts: vec!["off".to_owned(), "high".to_owned(), "max".to_owned()],
                context_window: 1_000_000,
                ..Default::default()
            },
            ModelDto {
                id: "deepseek/deepseek-flash".to_owned(),
                name: "deepseek-flash".to_owned(),
                provider_name: "Work DeepSeek".to_owned(),
                provider_account: "Personal".to_owned(),
                available_efforts: vec![
                    "off".to_owned(),
                    "low".to_owned(),
                    "medium".to_owned(),
                    "high".to_owned(),
                ],
                context_window: 1_000_000,
                ..Default::default()
            },
        ];
        app.activity.insert(
            "demo-1".to_owned(),
            ActivityDto {
                session_id: "demo-1".to_owned(),
                state: "running".to_owned(),
                running_turn_id: Some("turn-1".to_owned()),
                pending_approval_count: 1,
            },
        );
        app.expanded_projects.insert("proj-demo".to_owned());
        app.expanded_projects.insert("proj-novel".to_owned());
        app.expanded_projects.insert("__none__".to_owned());
        app.selected = Some("demo-1".to_owned());
        app.tabs = vec!["demo-1".to_owned()];
        app.turns = vec![
            TurnDto {
                id: "turn-child".to_owned(),
                session_id: "demo-1".to_owned(),
                status: "running".to_owned(),
                agent_id: "reviewer".to_owned(),
                goal: "审查 native 布局改动".to_owned(),
                nested: true,
            },
            TurnDto {
                id: "turn-1".to_owned(),
                session_id: "demo-1".to_owned(),
                status: "running".to_owned(),
                agent_id: "lead".to_owned(),
                goal: "梳理剩余工作".to_owned(),
                nested: false,
            },
        ];
        app.events = demo_events();
        for event in &mut app.events {
            if event.turn_id.is_none() {
                event.turn_id = Some("turn-1".to_owned());
            }
            if event.kind == "user.message" && event.cursor.is_empty() {
                event.cursor = event.seq.to_string();
            }
        }
        app.files = demo_files("");
        app.changes = Some(demo_changes());
        app.pending = vec![
            PendingDto {
                id: "demo-pending-1".to_owned(),
                session_id: "demo-1".to_owned(),
                content: "先把 native 的队列接上".to_owned(),
                position: 0,
                status: "queued".to_owned(),
                ..Default::default()
            },
            PendingDto {
                id: "demo-pending-2".to_owned(),
                session_id: "demo-1".to_owned(),
                content: "再补文件 Stage".to_owned(),
                position: 1,
                status: "queued".to_owned(),
                ..Default::default()
            },
        ];
        app
    }

    fn build_commands(&mut self) {
        self.commands
            .register(Command::new("native.refresh", t!("刷新会话")).category(t!("连接")))
            .register(Command::new("updater.check", t!("检查更新")).category(t!("连接")))
            .register(Command::new("native.inspector", t!("切换检查器")).category(t!("视图")))
            .register(Command::new("theme.toggle", t!("切换深色 / 浅色主题")).category(t!("外观")))
            .register(Command::new("theme.default-dark", t!("深色")).category(t!("外观")))
            .register(Command::new("theme.default-light", t!("浅色")).category(t!("外观")))
            .register(Command::new("module.sessions", t!("模块：会话")).category(t!("模块")))
            .register(Command::new("module.workers", t!("模块：专家团")).category(t!("模块")))
            .register(Command::new("module.knowledge", t!("模块：知识库")).category(t!("模块")))
            .register(Command::new("module.skills", t!("模块：技能")).category(t!("模块")))
            .register(Command::new("module.plugins", t!("模块：插件")).category(t!("模块")))
            .register(Command::new("module.mcp", t!("模块：连接器")).category(t!("模块")))
            .register(Command::new("module.automations", t!("模块：自动化")).category(t!("模块")))
            .register(Command::new("module.usage", t!("模块：用量")).category(t!("模块")))
            .register(Command::new("module.settings", t!("模块：设置")).category(t!("模块")));
    }

    pub fn selected_id(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn compose_open(&self) -> bool {
        self.compose_open
    }

    pub fn compose_agent(&self) -> &str {
        &self.compose_agent
    }

    pub fn compose_project_label(&self) -> Option<String> {
        self.compose_project
            .as_deref()
            .map(|id| self.project_label(id))
    }

    pub fn attachment_count(&self) -> usize {
        self.attachments.len()
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn theme_id(&self) -> &'static str {
        self.theme_id
    }

    pub fn theme_scheme(&self) -> crate::prefs::ColorScheme {
        self.theme_scheme
    }

    pub fn theme_dark(&self) -> bool {
        self.theme_dark
    }

    pub fn zoom_percent(&self) -> u32 {
        self.zoom_percent
    }

    pub fn reduce_motion(&self) -> crate::prefs::ReduceMotion {
        self.reduce_motion
    }

    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    pub fn inspector_open(&self) -> bool {
        self.inspector_open
    }

    pub fn right_maximized(&self) -> bool {
        self.right_maximized
    }

    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn pending_contents(&self) -> Vec<String> {
        self.pending
            .iter()
            .map(|item| item.content.clone())
            .collect()
    }

    pub fn draft(&self) -> &str {
        &self.draft
    }

    pub fn approval_decided(&self, id: &str) -> bool {
        self.decided_approvals.contains(id)
    }

    pub fn ask_answered(&self, id: &str) -> bool {
        self.answered_asks.contains(id)
    }

    pub fn ask_dismissed(&self, id: &str) -> bool {
        self.dismissed_asks.contains(id)
    }

    /// Whether the owning turn reached a terminal status; a request left open by
    /// a finished/cancelled turn no longer waits on anyone (reference hides it).
    fn turn_is_terminal(&self, turn_id: &Option<String>) -> bool {
        let Some(id) = turn_id else { return false };
        self.turns
            .iter()
            .find(|turn| &turn.id == id)
            .map(|turn| {
                matches!(
                    turn.status.as_str(),
                    "completed" | "failed" | "cancelled" | "canceled" | "error"
                )
            })
            .unwrap_or(false)
    }

    /// A permission stops waiting once decided (live or replayed from history) or
    /// its turn ended. History scan keeps reloads from re-showing stale buttons.
    fn approval_closed(&self, event: &EventDto) -> bool {
        let id = payload_str(event, "approvalId");
        if !id.is_empty() && self.decided_approvals.contains(&id) {
            return true;
        }
        if self.turn_is_terminal(&event.turn_id) {
            return true;
        }
        !id.is_empty()
            && self
                .events
                .iter()
                .any(|e| e.kind == "permission.decided" && payload_str(e, "approvalId") == id)
    }

    /// How a permission ended, for the transcript row.
    fn approval_outcome(&self, event: &EventDto) -> RequestOutcome {
        let id = payload_str(event, "approvalId");
        if let Some((approved, scope)) = self.approval_results.get(&id) {
            return if *approved {
                RequestOutcome::Allowed {
                    session: scope == "session",
                }
            } else {
                RequestOutcome::Rejected
            };
        }
        if let Some(decided) = self.events.iter().find(|e| {
            e.kind == "permission.decided" && !id.is_empty() && payload_str(e, "approvalId") == id
        }) {
            let approved = decided.payload["approved"].as_bool().unwrap_or(false);
            return if approved {
                RequestOutcome::Allowed {
                    session: payload_str(decided, "scope") == "session",
                }
            } else {
                RequestOutcome::Rejected
            };
        }
        if self.turn_is_terminal(&event.turn_id) {
            return RequestOutcome::Expired;
        }
        RequestOutcome::Waiting
    }

    /// How a question ended, for the transcript row.
    fn ask_outcome(&self, event: &EventDto) -> RequestOutcome {
        let mut id = payload_str(event, "askId");
        if id.is_empty() {
            id = payload_str(event, "callId");
        }
        if let Some(answer) = self.answers.get(&id) {
            return RequestOutcome::Answered(answer.clone());
        }
        if self.answered_asks.contains(&id) {
            return RequestOutcome::Answered(String::new());
        }
        if self.dismissed_asks.contains(&id) {
            return RequestOutcome::Dismissed;
        }
        if self.turn_is_terminal(&event.turn_id) {
            return RequestOutcome::Expired;
        }
        if self.ask_closed(event) {
            return RequestOutcome::Answered(String::new());
        }
        RequestOutcome::Waiting
    }

    /// Whether the `/` picker is showing for the current draft.
    fn slash_picker_open(&self) -> bool {
        let running = self
            .activity
            .get(self.selected.as_deref().unwrap_or_default())
            .is_some_and(|activity| activity.running_turn_id.is_some())
            || self
                .turns
                .iter()
                .any(|turn| !turn.nested && turn.status == "running");
        let waiting = self.events.iter().any(|event| {
            (event.kind == "permission.ask" && !self.approval_closed(event))
                || (event.kind == "ask_user.pending" && !self.ask_closed(event))
        });
        if running || waiting {
            return false;
        }
        self.draft
            .strip_prefix('/')
            .filter(|rest| !rest.contains(char::is_whitespace))
            .is_some_and(|rest| {
                let query = rest.to_lowercase();
                self.slash_dismissed.as_deref() != Some(query.as_str())
            })
    }

    /// Whether a dialog or the command palette is up. Overlays own Escape and
    /// the number keys while they are open.
    fn overlay_open(&self) -> bool {
        self.palette.is_open()
            || self.project_open
            || self.rename_open
            || self.delete_open
            || self.attach_open
            || self.provider_open
            || self.commit_open
            || self.remote_open
            || self.cred_open
            || self.ai_diff.is_some()
            || self.row_editor.is_some()
            || self.show_skills
            || self.show_experts
    }

    /// Show a file a tool row mentions in the Files panel: expand its parent
    /// branches, scroll the row into view and select the document.
    fn reveal_file(&mut self, path: &str) {
        let Some(project_id) = self.current_project() else {
            self.toasts.warning(&self.ctx, t!("当前会话没有关联项目"));
            return;
        };
        let directory = self
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .map(|project| project.directory.clone())
            .unwrap_or_default();
        let relative = project_relative(path, &directory);
        if relative.is_empty() {
            return;
        }
        self.open_right_tab(TAB_FILES);
        let root = file_path_root(&relative).to_owned();
        self.load_files(root);
        let mut dir = parent_file_path(&relative);
        while !file_path_is_root(&dir) {
            self.files_expanded.insert(dir.clone());
            self.request_file_dir(project_id.clone(), dir.clone());
            dir = parent_file_path(&dir);
        }
        self.files_reveal_pending = true;
        self.load_file(relative);
    }

    /// The sub-agent that raised a request, when it belongs to a child turn.
    fn request_origin(&self, event: &EventDto) -> Option<String> {
        let turn = event.turn_id.as_deref()?;
        let delegate = self.events.iter().find(|other| {
            other.kind == "delegate.started" && payload_str(other, "childTurnId") == turn
        })?;
        let agent = payload_str(delegate, "agentId");
        (!agent.is_empty()).then(|| {
            crate::i18n::fill(
                crate::i18n::tr("{agent} · 专家"),
                &[("agent", agent.to_owned())],
            )
        })
    }

    /// The dock's face for the oldest waiting request, and the reply chosen
    /// this frame. The dock is the only place that answers; the transcript
    /// rows only record how each request ended.
    fn request_dock(
        &self,
        ui: &mut egui::Ui,
        event: &EventDto,
        position: (usize, usize),
    ) -> Option<UiAction> {
        let origin = self.request_origin(event);
        let overlays_open = self.overlay_open();
        let permission = event.kind == "permission.ask";
        let mut id = payload_str(event, if permission { "approvalId" } else { "askId" });
        if !permission && id.is_empty() {
            id = payload_str(event, "callId");
        }
        let question = {
            let value = payload_str(event, "question");
            if value.is_empty() {
                payload_text(&event.payload).unwrap_or_else(|| t!("需要确认").to_owned())
            } else {
                value
            }
        };
        let labels = payload_form_labels(event);
        let form_note = if labels.is_empty() {
            String::new()
        } else {
            crate::i18n::fill(
                crate::i18n::tr("表单：{}；按 「字段: 值」 逐行回答"),
                &[("", labels.join(" / "))],
            )
        };
        let subject = if permission {
            payload_str(event, "tool")
        } else {
            String::new()
        };
        let detail = if permission {
            payload_str(event, "description")
        } else {
            question
        };
        let note = if permission {
            payload_str(event, "reason")
        } else {
            form_note
        };
        let scopes = if permission {
            payload_strings(event, "scopeOptions")
        } else {
            Vec::new()
        };
        let options = if permission {
            Vec::new()
        } else {
            payload_strings(event, "options")
        };
        let default_option = if permission {
            String::new()
        } else {
            payload_str(event, "defaultOption")
        };
        let view = RequestView {
            id: id.as_str(),
            kind: if permission {
                RequestKind::Permission
            } else {
                RequestKind::Question
            },
            subject: subject.as_str(),
            detail: detail.as_str(),
            note: note.as_str(),
            origin: origin.as_deref(),
            options: options.as_slice(),
            default_option: default_option.as_str(),
            scopes: scopes.as_slice(),
            position,
            busy: self.busy_actions.contains(&id),
            shortcuts: !permission && !overlays_open,
        };
        view.show(ui).map(|reply| match reply {
            RequestReply::Allow(scope) => UiAction::Approval {
                id,
                approved: true,
                scope,
            },
            RequestReply::Reject => UiAction::Approval {
                id,
                approved: false,
                scope: "once".to_owned(),
            },
            RequestReply::Answer(answer) => UiAction::Ask { id, answer },
            RequestReply::Dismiss => UiAction::DismissAsk { id },
        })
    }

    /// A question stops waiting once answered / dismissed (live or replayed), its
    /// ask_user tool completed, or its turn ended.
    fn ask_closed(&self, event: &EventDto) -> bool {
        let mut id = payload_str(event, "askId");
        if id.is_empty() {
            id = payload_str(event, "callId");
        }
        if self.answered_asks.contains(&id) || self.dismissed_asks.contains(&id) {
            return true;
        }
        if self.turn_is_terminal(&event.turn_id) {
            return true;
        }
        let call = payload_str(event, "callId");
        self.events.iter().any(|e| {
            e.kind == "tool.completed"
                && ((!call.is_empty() && payload_str(e, "callId") == call)
                    || (tool_name(e) == "ask_user"
                        && e.turn_id == event.turn_id
                        && e.seq > event.seq))
        })
    }

    fn current(&self) -> Option<&SessionDto> {
        let id = self.selected.as_deref()?;
        self.sessions.iter().find(|session| session.id == id)
    }

    fn session_title(session: &SessionDto) -> &str {
        if session.title.trim().is_empty() {
            t!("未命名会话")
        } else {
            &session.title
        }
    }

    fn mode(&self) -> ThemeMode {
        if self.theme_dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        }
    }

    /// `system` follows the OS appearance; light/dark pin it.
    fn scheme_is_dark(scheme: crate::prefs::ColorScheme, ctx: &Context) -> bool {
        match scheme {
            crate::prefs::ColorScheme::Light => false,
            crate::prefs::ColorScheme::Dark => true,
            crate::prefs::ColorScheme::System => ctx
                .system_theme()
                .is_none_or(|appearance| appearance == egui::Theme::Dark),
        }
    }

    fn effective_theme_id(&self) -> &'static str {
        self.theme_id
    }

    pub(crate) fn effective_theme(&self) -> Theme {
        Theme::named(self.effective_theme_id(), self.mode())
    }

    fn set_theme(&mut self, _id: &'static str, dark: bool) {
        self.theme_id = "system-blue";
        self.theme_dark = dark;
        let ctx = self.ctx.clone();
        self.sync_applied_theme(&ctx);
    }

    fn set_scheme(&mut self, scheme: crate::prefs::ColorScheme) {
        self.theme_scheme = scheme;
        let ctx = self.ctx.clone();
        let dark = Self::scheme_is_dark(scheme, &ctx);
        self.set_theme(self.theme_id, dark);
    }

    fn apply_zoom(&self, ctx: &Context) {
        ctx.set_zoom_factor(self.zoom_percent as f32 / 100.0);
    }

    fn set_zoom(&mut self, percent: u32) {
        self.zoom_percent = percent.clamp(50, 200);
        let ctx = self.ctx.clone();
        self.apply_zoom(&ctx);
    }

    fn reduce_motion_enabled(&self) -> bool {
        match self.reduce_motion {
            crate::prefs::ReduceMotion::System => crate::prefs::system_reduce_motion(),
            crate::prefs::ReduceMotion::On => true,
            crate::prefs::ReduceMotion::Off => false,
        }
    }

    fn apply_reduce_motion(&self, ctx: &Context) {
        danmo_ui::widgets::set_reduce_motion(ctx, self.reduce_motion_enabled());
    }

    fn set_reduce_motion(&mut self, mode: crate::prefs::ReduceMotion) {
        self.reduce_motion = mode;
        let ctx = self.ctx.clone();
        self.apply_reduce_motion(&ctx);
    }

    /// Install the effective theme into egui once per appearance change.
    fn sync_applied_theme(&mut self, ctx: &Context) {
        let id = self.effective_theme_id();
        let dark = self.theme_dark;
        if self.theme_applied == Some((id, dark)) {
            return;
        }
        apply_theme(
            ctx,
            &Theme::named(
                id,
                if dark {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                },
            ),
        );
        self.theme_applied = Some((id, dark));
    }

    /// Check the release manifest (Tauri-compatible latest.json) in the background.
    fn check_updates(&mut self) {
        if matches!(
            self.update,
            crate::updater::State::Checking
                | crate::updater::State::Downloading
                | crate::updater::State::Installing
        ) {
            return;
        }
        self.update = crate::updater::State::Checking;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Loaded::UpdateChecked(crate::updater::check()));
            ctx.request_repaint();
        });
    }

    /// Download, verify and hand off to the platform installer, then restart.
    fn install_update(&mut self, update: crate::updater::Update) {
        self.update = crate::updater::State::Downloading;
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            // Success exits the process (helper swaps the bundle and relaunches).
            let result =
                crate::updater::download(&update).and_then(|path| crate::updater::apply(&path));
            if let Err(error) = result {
                let _ = tx.send(Loaded::UpdateFailed(error));
                ctx.request_repaint();
            }
        });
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
                Ok(sessions) => Loaded::Sessions {
                    sessions,
                    projects: api.projects().unwrap_or_default(),
                    activity: api.activity().unwrap_or_default(),
                    agents: api.agents().unwrap_or_default(),
                    models: api.models().unwrap_or_default(),
                },
                Err(error) => Loaded::SessionsFailed(error),
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn select_session(&mut self, id: String) {
        if self.compose_open {
            self.compose_open = false;
            self.compose_project = None;
            self.compose_busy = false;
            self.restore_composer_details_after_compose();
        }
        if self.selected.as_deref() == Some(id.as_str()) {
            return;
        }
        self.selected = Some(id.clone());
        if !self.tabs.contains(&id) {
            self.tabs.push(id.clone());
        }
        if let Some(session) = self.sessions.iter().find(|session| session.id == id) {
            self.send_agent = session.agent_id.clone().unwrap_or_default();
            // The reference Composer restores the session's last-used model and
            // thinking level; the effort rides the model id as a suffix.
            let (mut base, effort) =
                split_model_effort(session.model_id.as_deref().unwrap_or_default());
            if !self.models.is_empty() && !self.models.iter().any(|model| model.id == base) {
                // Removed/disabled model: fall back like the reference sync.
                base = self.models[0].id.clone();
                self.effort = self.models[0]
                    .available_efforts
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "off".to_owned());
            } else if let Some(effort) = effort {
                self.effort = effort;
            }
            self.send_model = base;
            self.plan_mode = session.plan_mode;
        }
        if let Some(project) = self
            .sessions
            .iter()
            .find(|session| session.id == id)
            .and_then(|session| session.project_id.clone())
        {
            self.expanded_projects.insert(project.clone());
            self.expanded_sessions.insert(project);
        }
        self.turns.clear();
        self.events.clear();
        self.pending.clear();
        self.files.clear();
        self.file_dirs.clear();
        self.files_expanded.clear();
        self.files_dir_loading.clear();
        self.files_dir_errors.clear();
        self.files_path.clear();
        self.files_filter.clear();
        self.files_loading = false;
        self.files_error = None;
        self.files_reveal_pending = false;
        self.file_selected = None;
        self.file_preview = None;
        self.file_loading = false;
        self.file_error = None;
        self.file_meta = FileMeta::default();
        self.file_exit_confirm = None;
        self.changes = None;
        self.changes_loading = false;
        self.changes_error = None;
        self.diff = None;
        self.diff_view = None;
        self.diff_target = None;
        self.changes_filter.clear();
        egui::Popup::close_id(&self.ctx, egui::Id::unique(USAGE_POPUP_ID));
        self.session_usage.reset();
        self.file_changes.reset();
        self.turn_busy = false;
        self.memories.reset();
        self.tables.reset();
        self.table_rows.reset();
        self.table_selected = None;
        self.memory_confirm = None;
        self.error = None;
        self.last_seq = 0;
        self.timeline_cache = TimelineCache::default();
        self.timeline_follow = true;
        self.timeline_scroll_to_bottom = true;
        self.stop_stream();
        if !self.network {
            return;
        }
        self.loading_session = true;
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match (api.turns(&id), api.pending(&id), api.events(&id)) {
                (Ok(turns), Ok(pending), Ok(events)) => Loaded::Session {
                    id,
                    turns,
                    pending,
                    events,
                },
                (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
                    Loaded::Error(error)
                }
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
        // Loaded::Session installs an atomic history snapshot and starts SSE
        // from its max seq. Connecting earlier would replay the whole history
        // through the live animation path and race the turns metadata.
        if self.current_project().is_some() {
            self.load_files(String::new());
            self.load_changes();
        }
    }

    fn project_label(&self, id: &str) -> String {
        self.projects
            .iter()
            .find(|project| project.id == id)
            .map(project_display_name)
            .unwrap_or_else(|| id.to_owned())
    }

    fn current_project(&self) -> Option<String> {
        self.current()
            .and_then(|session| session.project_id.clone())
    }

    fn composer_project(&self) -> Option<&ProjectDto> {
        let project_id = if self.compose_open {
            self.compose_project.as_deref()
        } else {
            self.current()
                .and_then(|session| session.project_id.as_deref())
        }?;
        self.projects
            .iter()
            .find(|project| project.id == project_id)
    }

    fn workspace_root_mentions(&self) -> Vec<WorkspaceRootMention> {
        let Some(project) = self.composer_project() else {
            return Vec::new();
        };
        let mut roots = vec![WorkspaceRootMention {
            token: "@main".to_owned(),
            path: project.directory.clone(),
            access: "read_write".to_owned(),
            description: t!("默认工作目录").to_owned(),
        }];
        roots.extend(
            project
                .accessible_directories
                .iter()
                .filter(|directory| !directory.alias.trim().is_empty())
                .map(|directory| WorkspaceRootMention {
                    token: format!("@{}", directory.alias.trim()),
                    path: directory.path.clone(),
                    access: directory.access.clone(),
                    description: directory.description.clone(),
                }),
        );
        roots
    }

    fn load_files(&mut self, path: String) {
        let Some(project_id) = self.current_project() else {
            self.files.clear();
            self.files_path.clear();
            self.files_error = Some(t!("当前会话没有关联项目").to_owned());
            return;
        };
        self.files_path = path.clone();
        self.files.clear();
        self.file_dirs.clear();
        self.files_expanded.clear();
        self.files_dir_loading.clear();
        self.files_dir_errors.clear();
        self.files_error = None;
        self.files_reveal_pending = false;
        self.files_loading = false;
        self.request_file_dir(project_id, path);
    }

    /// Load one directory without disturbing the selected document. Directory
    /// contents are cached so expanding a branch never replaces the preview.
    fn request_file_dir(&mut self, project_id: String, path: String) {
        if file_path_root(&path) != file_path_root(&self.files_path) {
            return;
        }
        let is_root = path == self.files_path;
        if self.files_dir_loading.contains(&path) || (is_root && self.files_loading) {
            return;
        }
        self.files_dir_errors.remove(&path);
        if is_root {
            self.files_loading = true;
            self.files_error = None;
        } else {
            self.files_dir_loading.insert(path.clone());
        }
        if !self.network {
            self.apply_file_listing(&project_id, path.clone(), demo_files(&path));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.list_files(&project_id, &path) {
                Ok(nodes) => Loaded::Files {
                    project_id,
                    path,
                    nodes,
                },
                Err(error) => Loaded::FilesFailed {
                    project_id,
                    path,
                    error,
                },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn refresh_file_tree(&mut self) {
        let Some(project_id) = self.current_project() else {
            return;
        };
        let root = self.files_path.clone();
        let expanded = self.files_expanded.clone();
        self.load_files(root.clone());
        self.files_expanded = expanded;
        for path in self.files_expanded.iter().cloned().collect::<Vec<_>>() {
            if path != root {
                self.request_file_dir(project_id.clone(), path);
            }
        }
    }

    fn clear_file_selection(&mut self) {
        self.file_selected = None;
        self.file_preview = None;
        self.file_loading = false;
        self.file_error = None;
        self.file_raw.clear();
        self.file_meta = FileMeta::default();
        self.file_exit_confirm = None;
    }

    fn apply_file_listing(&mut self, project_id: &str, path: String, mut nodes: Vec<FileNodeDto>) {
        if self.current_project().as_deref() != Some(project_id)
            || file_path_root(&path) != file_path_root(&self.files_path)
        {
            return;
        }
        nodes.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        self.files_dir_loading.remove(&path);
        self.files_dir_errors.remove(&path);
        if self.files_path == path {
            self.files = nodes;
            self.files_loading = false;
            self.files_error = None;
        } else {
            self.file_dirs.insert(path, nodes);
        }
    }

    fn load_file(&mut self, path: String) {
        let Some(project_id) = self.current_project() else {
            return;
        };
        self.file_selected = Some(path.clone());
        self.file_preview = None;
        self.file_loading = true;
        self.file_error = None;
        self.file_exit_confirm = None;
        self.file_raw.clear();
        if !self.network {
            if let Some(content) = demo_file_content(&path) {
                self.file_preview = Some(file_preview(&self.ctx, &content));
                self.file_raw = content.content.clone();
                self.file_meta = FileMeta {
                    size: content.size,
                    modified: content.modified,
                };
            }
            self.file_loading = false;
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.read_file(&project_id, &path) {
                Ok(content) => Loaded::FileContent {
                    project_id,
                    path,
                    content,
                },
                Err(error) => Loaded::FilesFailed {
                    project_id,
                    path,
                    error,
                },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn load_changes(&mut self) {
        let Some(project_id) = self.current_project() else {
            self.changes = None;
            self.changes_error = Some(t!("当前会话没有关联项目").to_owned());
            return;
        };
        self.changes_error = None;
        self.diff = None;
        self.diff_target = None;
        if !self.network {
            self.changes = Some(demo_changes());
            self.changes_loading = false;
            return;
        }
        self.changes_loading = true;
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.git_changes(&project_id) {
                Ok(changes) => Loaded::Changes {
                    project_id,
                    changes,
                },
                Err(error) => Loaded::ChangesFailed { error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn load_diff(&mut self, path: String, staged: bool) {
        let Some(project_id) = self.current_project() else {
            return;
        };
        self.diff_target = Some((path.clone(), staged));
        self.diff = None;
        self.diff_view = None;
        if !self.network {
            let diff = demo_diff(&path, staged);
            self.diff_view = Some(DiffView::from_patch(
                &diff.patch,
                Language::from_path(&path),
            ));
            self.diff = Some(diff);
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.git_diff(&project_id, &path, staged) {
                Ok(diff) => Loaded::Diff {
                    project_id,
                    path,
                    staged,
                    diff,
                },
                Err(error) => Loaded::ChangesFailed { error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn handle_changes_action(&mut self, action: ChangesUiAction) {
        match action {
            ChangesUiAction::Refresh => self.load_changes(),
            ChangesUiAction::Open { path, staged } => self.load_diff(path, staged),
            ChangesUiAction::Back => {
                self.diff = None;
                self.diff_view = None;
                self.diff_target = None;
            }
            ChangesUiAction::Stage { path, staged } => {
                if !self.network {
                    if let Some(changes) = self.changes.as_mut() {
                        if let Some(change) = changes.changes.iter_mut().find(|c| c.file == path) {
                            change.staged = staged;
                        }
                    }
                    self.toasts.success(&self.ctx, t!("已更新暂存（演示数据）"));
                    return;
                }
                let Some(project) = self.current_project() else {
                    return;
                };
                let api = self.api.clone();
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let message = match api.git_stage(&project, &[path], staged) {
                        Ok(changes) => Loaded::Changes {
                            project_id: project,
                            changes,
                        },
                        Err(error) => Loaded::ChangesFailed { error },
                    };
                    let _ = tx.send(message);
                    ctx.request_repaint();
                });
            }
            ChangesUiAction::StageAll { stage } => {
                let Some(project) = self.current_project() else {
                    return;
                };
                let paths: Vec<String> = self
                    .changes
                    .as_ref()
                    .map(|changes| {
                        changes
                            .changes
                            .iter()
                            .filter(|change| change.staged != stage)
                            .map(|change| change.file.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                if paths.is_empty() {
                    return;
                }
                if !self.network {
                    if let Some(changes) = self.changes.as_mut() {
                        for change in &mut changes.changes {
                            if paths.contains(&change.file) {
                                change.staged = stage;
                            }
                        }
                    }
                    self.toasts
                        .success(&self.ctx, t!("已更新暂存区（演示数据）"));
                    return;
                }
                let api = self.api.clone();
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let message = match api.git_stage(&project, &paths, stage) {
                        Ok(changes) => Loaded::Changes {
                            project_id: project,
                            changes,
                        },
                        Err(error) => Loaded::ChangesFailed { error },
                    };
                    let _ = tx.send(message);
                    ctx.request_repaint();
                });
            }
            ChangesUiAction::CopyPath { path } => {
                self.ctx.copy_text(path);
                self.toasts.success(&self.ctx, t!("已复制路径"));
            }
            ChangesUiAction::Checkout { branch } => {
                if !self.network {
                    if let Some(changes) = self.changes.as_mut() {
                        changes.branch = branch;
                    }
                    self.toasts.success(&self.ctx, t!("已切换分支（演示数据）"));
                    return;
                }
                let Some(project) = self.current_project() else {
                    return;
                };
                let api = self.api.clone();
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let result = api.git_checkout(&project, &branch);
                    if let Err(error) = result {
                        let _ = tx.send(Loaded::ChangesFailed { error });
                    }
                    if let Ok(changes) = api.git_changes(&project) {
                        let _ = tx.send(Loaded::Changes {
                            project_id: project,
                            changes,
                        });
                    }
                    ctx.request_repaint();
                });
            }
            ChangesUiAction::Commit { message } => {
                if !self.network {
                    if let Some(changes) = self.changes.as_mut() {
                        changes.changes.retain(|c| !c.staged);
                    }
                    self.toasts.success(
                        &self.ctx,
                        crate::i18n::fill(
                            t!("已提交（演示数据）：{message}"),
                            &[("message", message.to_owned())],
                        ),
                    );
                    return;
                }
                let Some(project) = self.current_project() else {
                    return;
                };
                let api = self.api.clone();
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let message_result = api.git_commit(&project, &message);
                    match message_result {
                        Ok(()) => {
                            let _ = tx.send(Loaded::Toast {
                                success: true,
                                message: t!("已提交").to_owned(),
                            });
                        }
                        Err(error) => {
                            let _ = tx.send(Loaded::Toast {
                                success: false,
                                message: error,
                            });
                        }
                    }
                    if let Ok(changes) = api.git_changes(&project) {
                        let _ = tx.send(Loaded::Changes {
                            project_id: project,
                            changes,
                        });
                    }
                    ctx.request_repaint();
                });
            }
        }
    }

    fn handle_file_action(&mut self, action: FileUiAction) {
        match action {
            FileUiAction::SwitchRoot(root) => {
                self.files_filter.clear();
                self.clear_file_selection();
                self.load_files(root);
            }
            FileUiAction::OpenDir(path) => {
                if !self.files_expanded.remove(&path) {
                    self.files_expanded.insert(path.clone());
                    if !self.file_dirs.contains_key(&path) {
                        if let Some(project_id) = self.current_project() {
                            self.request_file_dir(project_id, path);
                        }
                    }
                }
            }
            FileUiAction::OpenFile(path) => self.load_file(path),
            FileUiAction::RetryDir(path) => {
                if let Some(project_id) = self.current_project() {
                    self.request_file_dir(project_id, path);
                }
            }
            FileUiAction::CollapseAll => self.files_expanded.clear(),
            FileUiAction::Refresh => self.refresh_file_tree(),
        }
    }

    fn queue_draft(&mut self) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let text = format!("{}{}", self.summon_prefix(), self.draft.trim());
        let attachments = self.attachment_payloads();
        if (text.trim().is_empty() && attachments.is_empty())
            || self.pending_busy.contains("enqueue")
        {
            return;
        }
        let agent_id = self.send_agent.clone();
        let model_id = self.effective_model();
        self.summon_experts.clear();
        self.summon_skills.clear();
        self.draft.clear();
        self.attachments.clear();
        if !self.network {
            self.pending.push(PendingDto {
                id: format!("demo-pending-{}", self.pending.len() + 1),
                session_id: id,
                content: text,
                position: self.pending.len() as i64,
                status: "queued".to_owned(),
                ..Default::default()
            });
            self.toasts.success(&self.ctx, t!("已加入队列（演示数据）"));
            return;
        }
        self.pending_busy.insert("enqueue".to_owned());
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api
                .enqueue_pending(&id, &text, &agent_id, &model_id, &attachments)
                .and_then(|()| api.pending(&id))
            {
                Ok(pending) => Loaded::Pending { pending },
                Err(error) => Loaded::PendingFailed {
                    error,
                    restore: Some(text),
                },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn mutate_pending(&mut self, action: PendingUiAction) {
        let Some(session_id) = self.selected.clone() else {
            return;
        };
        match &action {
            PendingUiAction::Delete { id }
            | PendingUiAction::Steer { id }
            | PendingUiAction::Move { id, .. }
            | PendingUiAction::Edit { id, .. } => {
                if self.pending_busy.contains(id) {
                    return;
                }
                self.pending_busy.insert(id.clone());
            }
            PendingUiAction::Clear => {
                if self.pending_busy.contains("clear") {
                    return;
                }
                self.pending_busy.insert("clear".to_owned());
            }
        }
        if !self.network {
            match action {
                PendingUiAction::Delete { id } => {
                    self.pending.retain(|item| item.id != id);
                }
                PendingUiAction::Steer { id } => {
                    if let Some(item) = self.pending.iter_mut().find(|item| item.id == id) {
                        item.status = "steering".to_owned();
                    }
                }
                PendingUiAction::Move { id, delta } => {
                    if let Some(index) = self.pending.iter().position(|item| item.id == id) {
                        let next = index as i32 + delta;
                        if next >= 0 && (next as usize) < self.pending.len() {
                            self.pending.swap(index, next as usize);
                        }
                    }
                }
                PendingUiAction::Edit { id, content } => {
                    if let Some(item) = self.pending.iter_mut().find(|item| item.id == id) {
                        item.content = content;
                    }
                }
                PendingUiAction::Clear => self.pending.clear(),
            }
            self.pending_busy.clear();
            return;
        }
        let reorder_ids = if let PendingUiAction::Move { ref id, delta } = action {
            let mut ids: Vec<String> = self.pending.iter().map(|item| item.id.clone()).collect();
            if let Some(index) = ids.iter().position(|item| item == id) {
                let next = index as i32 + delta;
                if next >= 0 && (next as usize) < ids.len() {
                    ids.swap(index, next as usize);
                }
            }
            Some(ids)
        } else {
            None
        };
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = match action {
                PendingUiAction::Delete { id } => api
                    .delete_pending(&session_id, &id)
                    .and_then(|()| api.pending(&session_id)),
                PendingUiAction::Steer { id } => api.steer_pending(&session_id, &id),
                PendingUiAction::Move { .. } => {
                    api.reorder_pending(&session_id, &reorder_ids.unwrap_or_default())
                }
                PendingUiAction::Edit { id, content } => api
                    .update_pending(&session_id, &id, &content)
                    .and_then(|()| api.pending(&session_id)),
                PendingUiAction::Clear => api
                    .clear_pending(&session_id)
                    .and_then(|()| api.pending(&session_id)),
            };
            let message = match result {
                Ok(pending) => Loaded::Pending { pending },
                Err(error) => Loaded::PendingFailed {
                    error,
                    restore: None,
                },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn perform_action(&mut self, action: UiAction) {
        match action {
            UiAction::Drill { turn_id } => {
                if self.drill_stack.last() != Some(&turn_id) {
                    self.drill_stack.push(turn_id);
                }
            }
            UiAction::OpenFile { path } => self.reveal_file(&path),
            UiAction::DownloadTurn { turn_id } => self.download_turn_log_for(turn_id),
            UiAction::Approval {
                id,
                approved,
                scope,
            } => {
                if self.busy_actions.contains(&id) {
                    return;
                }
                if !self.network {
                    self.decided_approvals.insert(id.clone());
                    self.approval_results.insert(id, (approved, scope));
                    self.toasts.success(&self.ctx, t!("审批已提交（演示数据）"));
                    return;
                }
                self.busy_actions.insert(id.clone());
                let api = self.api.clone();
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let message = match api.decide_approval(&id, approved, &scope) {
                        Ok(()) => Loaded::ApprovalDone {
                            id,
                            approved,
                            scope,
                        },
                        Err(error) => Loaded::ActionFailed { id, error },
                    };
                    let _ = tx.send(message);
                    ctx.request_repaint();
                });
            }
            UiAction::DismissAsk { id } => {
                self.dismissed_asks.insert(id);
                self.toasts.success(&self.ctx, t!("已忽略该问题"));
            }
            UiAction::Ask { id, answer } => {
                if self.busy_actions.contains(&id) {
                    return;
                }
                if !self.network {
                    self.answered_asks.insert(id.clone());
                    self.answers.insert(id, answer);
                    self.toasts.success(&self.ctx, t!("回答已提交（演示数据）"));
                    return;
                }
                self.busy_actions.insert(id.clone());
                let api = self.api.clone();
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let message = match api.resolve_ask(&id, &answer) {
                        Ok(()) => Loaded::AskDone { id, answer },
                        Err(error) => Loaded::ActionFailed { id, error },
                    };
                    let _ = tx.send(message);
                    ctx.request_repaint();
                });
            }
        }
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
        self.stream_generation = self.stream_generation.wrapping_add(1);
        let generation = self.stream_generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        self.stream_alive = true;
        self.last_stream_retry = Instant::now();
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let since = self
            .events
            .iter()
            .filter_map(|event| event.cursor.parse::<i64>().ok())
            .max()
            .unwrap_or(0);
        std::thread::spawn(move || {
            let result = api.stream_events(&id, since, &cancel, |event| {
                let _ = tx.send(Loaded::Event {
                    id: id.clone(),
                    generation,
                    event,
                });
                // Coalesce bursts into display frames. request_repaint_after keeps
                // the earliest deadline, so a replay cannot schedule hundreds of
                // immediate full-timeline layouts.
                ctx.request_repaint_after(Duration::from_millis(16));
            });
            let _ = result;
            let _ = tx.send(Loaded::StreamEnded { id, generation });
            ctx.request_repaint();
        });
    }

    fn ensure_compose_defaults(&mut self) {
        if self.compose_agent.is_empty() {
            let recent = self
                .sessions
                .first()
                .and_then(|session| session.agent_id.clone())
                .filter(|id| self.agents.iter().any(|agent| &agent.id == id));
            self.compose_agent = recent
                .or_else(|| {
                    self.agents
                        .iter()
                        .find(|agent| agent.mode != "subagent")
                        .map(|agent| agent.id.clone())
                })
                .or_else(|| self.agents.first().map(|agent| agent.id.clone()))
                .unwrap_or_default();
        }
        if self.compose_model.is_empty() {
            let recent = self
                .sessions
                .first()
                .and_then(|session| session.model_id.clone())
                .map(|model| split_model_effort(&model).0)
                .filter(|model| self.models.iter().any(|item| &item.id == model));
            self.compose_model = recent
                .or_else(|| self.models.first().map(|model| model.id.clone()))
                .unwrap_or_default();
        }
    }

    /// Keep the Composer selection valid when models load or disappear, as the
    /// reference store's syncModelSelection does; never auto-pick new models.
    fn sync_model_selection(&mut self) {
        if self.models.is_empty() {
            return;
        }
        let fallback = self.models[0].clone();
        let fallback_effort = fallback
            .available_efforts
            .first()
            .cloned()
            .unwrap_or_else(|| "off".to_owned());
        if !self.send_model.is_empty()
            && !self.models.iter().any(|model| model.id == self.send_model)
        {
            self.send_model = fallback.id.clone();
            self.effort = fallback_effort.clone();
        }
        if !self.compose_model.is_empty()
            && !self
                .models
                .iter()
                .any(|model| model.id == self.compose_model)
        {
            self.compose_model = fallback.id;
            self.effort = fallback_effort;
        }
    }

    /// Efforts offered by the model currently in the Composer.
    fn composer_efforts(&self) -> Vec<String> {
        let base = if self.compose_open {
            self.compose_model.clone()
        } else {
            self.send_model.clone()
        };
        self.models
            .iter()
            .find(|model| model.id == base)
            .map(|model| model.available_efforts.clone())
            .filter(|efforts| !efforts.is_empty())
            .unwrap_or_else(|| {
                vec![
                    "off".to_owned(),
                    "low".to_owned(),
                    "medium".to_owned(),
                    "high".to_owned(),
                ]
            })
    }

    /// Persist the Composer's model + effort onto the session so the next
    /// select restores exactly this combination (reference watch on selection).
    fn persist_session_model(&mut self) {
        if self.compose_open {
            return;
        }
        let Some(id) = self.selected.clone() else {
            return;
        };
        let model = self.effective_model();
        if let Some(session) = self.sessions.iter_mut().find(|session| session.id == id) {
            session.model_id = Some(model.clone());
        }
        if !self.network {
            return;
        }
        let api = self.api.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = api.patch_session(&id, serde_json::json!({ "modelId": model }));
            ctx.request_repaint();
        });
    }

    fn reveal_composer_details_for_compose(&mut self) {
        if self.composer_details_restore.is_none() {
            self.composer_details_restore = Some(self.composer_details_open);
        }
        self.composer_details_open = true;
    }

    fn restore_composer_details_after_compose(&mut self) {
        if let Some(open) = self.composer_details_restore.take() {
            self.composer_details_open = open;
        }
    }

    fn insert_workbench_message(&mut self, request: crate::modules::workbench::ComposerInsert) {
        let same_project = self
            .current()
            .and_then(|session| session.project_id.as_deref())
            == Some(request.project_id.as_str());
        if !same_project {
            self.new_session(Some(request.project_id));
        }
        if !self.draft.trim().is_empty() {
            self.draft.push_str("\n\n");
        }
        self.draft.push_str(request.text.trim());
        for skill in request.skills {
            if !self.summon_skills.contains(&skill) {
                self.summon_skills.push(skill);
            }
        }
        self.open_module(Module::Sessions);
        self.refocus_composer = true;
        self.toasts.success(&self.ctx, t!("已添加到 Composer"));
    }

    fn new_session(&mut self, project_id: Option<String>) {
        self.ensure_compose_defaults();
        let project_id = project_id
            .or_else(|| {
                self.current()
                    .and_then(|session| session.project_id.clone())
            })
            .or_else(|| self.projects.first().map(|project| project.id.clone()));
        self.compose_open = true;
        self.compose_project = project_id.clone();
        self.compose_busy = false;
        self.sending = false;
        self.error = None;
        self.draft.clear();
        self.reveal_composer_details_for_compose();
        if let Some(project_id) = project_id {
            self.expanded_projects.insert(project_id);
        }
    }

    fn cancel_compose(&mut self) {
        self.compose_open = false;
        self.compose_project = None;
        self.compose_busy = false;
        self.restore_composer_details_after_compose();
        if self.selected.is_none() {
            if let Some(first) = self.sessions.first().map(|session| session.id.clone()) {
                self.select_session(first);
            }
        }
    }

    fn create_session(&mut self, text: String) {
        if self.sending {
            return;
        }
        let text = format!("{}{}", self.summon_prefix(), text);
        self.summon_experts.clear();
        self.summon_skills.clear();
        let agent_id = self.compose_agent.clone();
        let model_id = if self.effort == "off" {
            self.compose_model.clone()
        } else {
            format!("{}/{}", self.compose_model, self.effort)
        };
        let project_id = self.compose_project.clone();
        let attachments = self.attachment_payloads();
        self.draft.clear();
        self.attachments.clear();
        self.sending = true;
        self.compose_busy = true;
        if !self.network {
            self.sending = false;
            self.compose_busy = false;
            self.compose_open = false;
            self.restore_composer_details_after_compose();
            let id = format!("demo-session-{}", self.sessions.len() + 1);
            let title: String = text.chars().take(24).collect();
            self.sessions.insert(
                0,
                SessionDto {
                    id: id.clone(),
                    title,
                    project_id: project_id.clone(),
                    agent_id: Some(agent_id),
                    model_id: Some(model_id),
                    content: text,
                    status: "running".to_owned(),
                    plan_mode: false,
                    created_at: Some("2026-12-08T12:30:00Z".to_owned()),
                    updated_at: Some("2026-12-08T12:30:00Z".to_owned()),
                },
            );
            self.compose_project = None;
            self.toasts.success(&self.ctx, t!("会话已创建（演示数据）"));
            self.select_session(id);
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.create_session(
                &text,
                project_id.as_deref(),
                &agent_id,
                &model_id,
                &attachments,
            ) {
                Ok(session) => Loaded::Created { session },
                Err(error) => Loaded::CreateFailed { text, error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn send(&mut self) {
        let text = format!("{}{}", self.summon_prefix(), self.draft.trim());
        self.summon_experts.clear();
        self.summon_skills.clear();
        if (text.trim().is_empty() && self.attachments.is_empty()) || self.sending {
            return;
        }
        if self.compose_open {
            self.create_session(text);
            return;
        }
        let Some(id) = self.selected.clone() else {
            return;
        };
        self.draft.clear();
        let attachments = self.attachment_payloads();
        let agent_id = self.send_agent.clone();
        let model_id = self.effective_model();
        if !self.network {
            self.attachments.clear();
            self.events.push(EventDto {
                seq: self.last_seq + 1,
                kind: "user.message".to_owned(),
                session_id: id,
                payload: serde_json::json!({ "content": text }),
                created_at: None,
                ..Default::default()
            });
            self.last_seq += 1;
            self.toasts.success(&self.ctx, t!("已发送（演示数据）"));
            return;
        }
        self.sending = true;
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.send_message(&id, &text, &attachments, &agent_id, &model_id) {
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
                Loaded::Sessions {
                    sessions,
                    projects,
                    activity,
                    agents,
                    models,
                } => {
                    self.loading_sessions = false;
                    let recovered =
                        self.sessions_retry_at.take().is_some() || self.sessions_retry_count > 0;
                    self.sessions_retry_count = 0;
                    if recovered {
                        self.error = None;
                    }
                    self.projects = projects;
                    self.activity = activity
                        .into_iter()
                        .map(|item| (item.session_id.clone(), item))
                        .collect();
                    if !agents.is_empty() {
                        self.agents = agents;
                    }
                    self.models = models;
                    self.ensure_compose_defaults();
                    self.sync_model_selection();
                    if self.expanded_projects.is_empty() {
                        for project in &self.projects {
                            self.expanded_projects.insert(project.id.clone());
                        }
                        self.expanded_projects.insert("__none__".to_owned());
                    }
                    let selected_exists = self
                        .selected
                        .as_deref()
                        .is_some_and(|id| sessions.iter().any(|session| session.id == id));
                    self.sessions = sessions;
                    if !selected_exists && !self.compose_open {
                        self.selected = None;
                        if let Some(first) = self.sessions.first() {
                            self.select_session(first.id.clone());
                        } else {
                            self.turns.clear();
                            self.events.clear();
                        }
                    }
                }
                Loaded::Forked { source, result } => {
                    let current = self.selected.as_deref() == Some(&source);
                    if current {
                        self.turn_busy = false;
                    }
                    match result {
                        Ok(session) => {
                            let id = session.id.clone();
                            if !self.sessions.iter().any(|s| s.id == id) {
                                self.sessions.insert(0, session);
                            }
                            if current && !self.compose_open {
                                self.select_session(id);
                            }
                            self.refresh_sessions();
                            self.toasts.success(&self.ctx, t!("已创建会话分支"));
                        }
                        Err(error) => {
                            self.toasts.danger(&self.ctx, error);
                        }
                    }
                }
                Loaded::Created { session } => {
                    self.sending = false;
                    self.compose_busy = false;
                    self.compose_open = false;
                    self.compose_project = None;
                    self.restore_composer_details_after_compose();
                    let id = session.id.clone();
                    if !self
                        .sessions
                        .iter()
                        .any(|existing| existing.id == session.id)
                    {
                        self.sessions.insert(0, session);
                    }
                    self.toasts.success(&self.ctx, t!("会话已创建"));
                    self.select_session(id);
                    self.refresh_sessions();
                }
                Loaded::ProjectCreated { project } => {
                    self.project_busy = false;
                    self.project_open = false;
                    self.expanded_projects.insert(project.id.clone());
                    self.toasts.success(
                        &self.ctx,
                        t!("已创建项目「{}」").replace("{}", &project.name),
                    );
                    self.refresh_sessions();
                }
                Loaded::Settings {
                    configs,
                    secret_storage,
                } => {
                    self.settings_loading = false;
                    self.settings_loaded = true;
                    self.model_busy.clear();
                    self.model_providers = configs;
                    self.model_secret_storage = secret_storage;
                    self.settings_error = None;
                    self.refresh_sessions();
                }
                Loaded::ModelCatalog { catalog } => {
                    self.provider_catalog = catalog;
                }
                Loaded::SettingsFailed { error } => {
                    self.settings_loading = false;
                    self.settings_loaded = true;
                    self.settings_error = Some(error);
                }
                Loaded::ProviderModels {
                    config_id,
                    models,
                    base_url,
                } => {
                    if self.provider_open && self.provider_config_id == config_id {
                        self.provider_models = merge_provider_models(models, &self.provider_models);
                        self.provider_suggested_base_url = base_url;
                    }
                }
                Loaded::ProviderRefreshDone { config_id, error } => {
                    if self.provider_open && self.provider_config_id == config_id {
                        self.provider_models_busy = false;
                        if let Some(error) = error.clone() {
                            self.provider_error = Some(error);
                        }
                    }
                    self.provider_refreshing = None;
                    if let Some(error) = error.filter(|_| !self.provider_open) {
                        self.toasts.danger(&self.ctx, error);
                    }
                }
                Loaded::ProviderConnected {
                    id,
                    models,
                    base_url,
                    configs,
                } => {
                    self.model_providers = configs;
                    if self.provider_open && self.provider_config_id == id {
                        self.provider_auth_busy = false;
                        self.provider_models_busy = false;
                        self.provider_edit = Some(id.clone());
                        self.provider_form.3.clear();
                        self.provider_existing_key = "present".into();
                        self.provider_models = models;
                        self.provider_suggested_base_url = base_url;
                        self.provider_stage = ProviderStage::Models;
                        self.provider_error = None;
                        self.toasts
                            .success(&self.ctx, t!("提供商已连接，请选择要启用的模型"));
                    }
                }
                Loaded::ProviderSaved { id, configs } => {
                    self.model_providers = configs;
                    self.refresh_sessions();
                    if self.provider_open && self.provider_config_id == id {
                        self.provider_auth_busy = false;
                        self.provider_open = false;
                        self.reset_provider_wizard();
                        self.toasts.success(&self.ctx, t!("模型选择已保存"));
                    }
                }
                Loaded::ProviderActionFailed { id, error } => {
                    if self.provider_open && self.provider_config_id == id {
                        self.provider_auth_busy = false;
                        self.provider_models_busy = false;
                        self.provider_error = Some(error);
                    } else {
                        self.toasts.danger(&self.ctx, error);
                    }
                }
                Loaded::SearchSaveDone { result, saved_key } => {
                    self.search_saving = false;
                    match result {
                        Ok(()) => {
                            self.search_existing_key = saved_key;
                            self.search_form.api_key.clear();
                            self.toasts.success(&self.ctx, t!("搜索配置已保存"));
                        }
                        Err(error) => self.toasts.danger(&self.ctx, error),
                    }
                }
                Loaded::RuntimeSaveDone { result } => {
                    self.runtime_saving = false;
                    match result {
                        Ok(config) => {
                            self.runtime_json = config.get("runtime").cloned().unwrap_or_default();
                            self.runtime_loaded = true;
                            self.runtime_status.reset();
                            self.toasts.success(&self.ctx, t!("运行时配置已保存"));
                        }
                        Err(error) => self.toasts.danger(&self.ctx, error),
                    }
                }
                Loaded::RuntimeDownloadDone => {
                    self.runtime_downloading = None;
                    self.runtime_status.reset();
                }
                Loaded::UpdateChecked(Ok(Some(update))) => {
                    let version = update.version.clone();
                    self.update = crate::updater::State::Available(update);
                    self.toasts.info(
                        &self.ctx,
                        crate::i18n::fill(
                            t!("发现新版本 {version}"),
                            &[("version", version.to_owned())],
                        ),
                    );
                }
                Loaded::UpdateChecked(Ok(None)) => {
                    self.update = crate::updater::State::UpToDate;
                }
                Loaded::UpdateChecked(Err(error)) => {
                    self.update = crate::updater::State::Failed(error);
                }
                Loaded::UpdateFailed(error) => {
                    self.update = crate::updater::State::Failed(error.clone());
                    self.toasts.danger(&self.ctx, error);
                }
                Loaded::Toast { success, message } => {
                    if success {
                        self.toasts.success(&self.ctx, message);
                    } else {
                        self.toasts.danger(&self.ctx, message);
                    }
                }
                Loaded::ProjectFailed { error } => {
                    self.project_busy = false;
                    self.toasts.danger(&self.ctx, error);
                }
                Loaded::CreateFailed { text, error } => {
                    self.sending = false;
                    self.compose_busy = false;
                    self.draft = text;
                    self.toasts.danger(&self.ctx, error);
                }
                Loaded::Turns { id, turns, pending } => {
                    if self.selected.as_deref() == Some(id.as_str()) {
                        self.turns = turns;
                        self.pending = pending;
                    }
                }
                Loaded::Session {
                    id,
                    turns,
                    pending,
                    events,
                } => {
                    if !turns.iter().any(|turn| turn.status == "running") {
                        self.activity.remove(&id);
                    }
                    if self.selected.as_deref() == Some(id.as_str()) {
                        self.turns = turns;
                        self.pending = pending;
                        self.last_seq = events.iter().map(|event| event.seq).max().unwrap_or(0);
                        self.events = events;
                        self.timeline_cache = TimelineCache::default();
                        self.loading_session = false;
                        self.start_stream();
                    }
                }
                Loaded::Event {
                    id,
                    generation,
                    event,
                } => {
                    if self.selected.as_deref() != Some(id.as_str())
                        || generation != self.stream_generation
                    {
                        continue;
                    }
                    if event.kind == "permission.decided" {
                        if let Some(approval_id) = event
                            .payload
                            .get("approvalId")
                            .and_then(serde_json::Value::as_str)
                        {
                            self.decided_approvals.insert(approval_id.to_owned());
                        }
                    }
                    let event_turn = event.turn_id.clone();
                    let event_kind = event.kind.clone();
                    let payload_status = payload_str(&event, "status");
                    if self.selected.as_deref() == Some(id.as_str()) {
                        match event_kind.as_str() {
                            "delegate.started" => {
                                self.record_child_turn_from_delegate(&id, &event);
                            }
                            "delegate.completed" => {
                                let child = payload_str(&event, "childTurnId");
                                let status = payload_str(&event, "status");
                                if !child.is_empty() && !status.is_empty() {
                                    if let Some(turn) =
                                        self.turns.iter_mut().find(|turn| turn.id == child)
                                    {
                                        if turn.nested && turn.status == "running" {
                                            turn.status = status;
                                        }
                                    }
                                }
                            }
                            "turn.paused" | "turn.pausing" => {
                                if let Some(turn) = self
                                    .turns
                                    .iter_mut()
                                    .find(|t| Some(&t.id) == event_turn.as_ref())
                                {
                                    turn.status = payload_str(&event, "status");
                                }
                            }
                            "turn.waiting" | "turn.running" | "turn.started" => {
                                if let Some(turn_id) = event_turn.clone() {
                                    let agent = payload_str(&event, "agentId");
                                    let goal = payload_str(&event, "goal");
                                    let nested = if let Some(turn) =
                                        self.turns.iter_mut().find(|turn| turn.id == turn_id)
                                    {
                                        turn.status = "running".to_owned();
                                        if turn.agent_id.is_empty() {
                                            turn.agent_id = agent;
                                        }
                                        if turn.goal.is_empty() {
                                            turn.goal = goal;
                                        }
                                        turn.nested
                                    } else {
                                        let nested = self.is_child_turn_id(&turn_id);
                                        self.turns.push(TurnDto {
                                            id: turn_id.clone(),
                                            session_id: id.clone(),
                                            status: "running".to_owned(),
                                            agent_id: agent,
                                            goal,
                                            nested,
                                        });
                                        nested
                                    };
                                    if !nested {
                                        if let Some(session) = self
                                            .sessions
                                            .iter_mut()
                                            .find(|session| session.id == id)
                                        {
                                            session.status = "running".to_owned();
                                        }
                                        self.activity.insert(
                                            id.clone(),
                                            ActivityDto {
                                                session_id: id.clone(),
                                                state: "running".to_owned(),
                                                running_turn_id: Some(turn_id),
                                                pending_approval_count: 0,
                                            },
                                        );
                                    }
                                }
                            }
                            "turn.ended" | "turn.failed" | "turn.cancelled" => {
                                let status = if payload_status.is_empty() {
                                    if event_kind == "turn.ended" {
                                        "completed".to_owned()
                                    } else {
                                        "cancelled".to_owned()
                                    }
                                } else {
                                    payload_status
                                };
                                let nested = if let Some(turn_id) = event_turn {
                                    let known =
                                        self.turns.iter_mut().find(|turn| turn.id == turn_id).map(
                                            |turn| {
                                                turn.status = status.clone();
                                                turn.nested
                                            },
                                        );
                                    known.unwrap_or_else(|| self.is_child_turn_id(&turn_id))
                                } else {
                                    false
                                };
                                if !nested {
                                    if let Some(session) =
                                        self.sessions.iter_mut().find(|session| session.id == id)
                                    {
                                        session.status = if status == "failed" {
                                            "failed".to_owned()
                                        } else if status == "cancelled" || status == "canceled" {
                                            "cancelled".to_owned()
                                        } else {
                                            "completed".to_owned()
                                        };
                                    }
                                    self.activity.remove(&id);
                                    self.session_usage.reset();
                                    // The turn footer lists this turn's changed
                                    // files; reload them once the turn settles.
                                    self.file_changes.reset();
                                    if event_kind != "turn.ended" {
                                        self.refresh_sessions();
                                    }
                                }
                            }
                            "session.completed" => {
                                self.activity.remove(&id);
                                if let Some(session) =
                                    self.sessions.iter_mut().find(|session| session.id == id)
                                {
                                    session.status = "completed".to_owned();
                                }
                                self.refresh_sessions();
                            }
                            _ => {}
                        }
                    }
                    if self.selected.as_deref() == Some(id.as_str()) && event.seq > self.last_seq {
                        self.last_seq = event.seq;
                        self.events.push(event);
                        if self.events.len() > 2000 {
                            let drop = self.events.len() - 2000;
                            self.events.drain(0..drop);
                        }
                    }
                }
                Loaded::StreamEnded { id, generation } => {
                    if self.selected.as_deref() == Some(id.as_str())
                        && generation == self.stream_generation
                    {
                        self.stream_alive = false;
                        self.last_stream_retry = Instant::now();
                    }
                }
                Loaded::Pending { pending } => {
                    self.pending = pending;
                    self.pending_busy.clear();
                }
                Loaded::Files {
                    project_id,
                    path,
                    nodes,
                } => self.apply_file_listing(&project_id, path, nodes),
                Loaded::FileContent {
                    project_id,
                    path,
                    content,
                } => {
                    if self.current_project().as_deref() == Some(project_id.as_str())
                        && self.file_selected.as_deref() == Some(path.as_str())
                    {
                        self.file_preview = Some(file_preview(&self.ctx, &content));
                        // Keep the raw source for text editing; without this the
                        // network-loaded editor opens blank (demo path already set it).
                        self.file_raw = content.content.clone();
                        self.file_meta = FileMeta {
                            size: content.size,
                            modified: content.modified,
                        };
                        self.file_loading = false;
                        self.file_error = None;
                    }
                }
                Loaded::AiDiff { path, diff } => {
                    self.ai_hunks = vec![true; count_hunks(&diff.patch)];
                    self.ai_diff = Some((path, diff));
                }
                Loaded::GitRemotes { remotes } => {
                    self.git_remotes.set(remotes);
                }
                Loaded::GitCreds { creds } => {
                    self.git_creds.set(creds);
                }
                Loaded::TableRows { rows } => {
                    self.table_rows.set(rows);
                }
                Loaded::FileReload { path } => {
                    if self.file_selected.as_deref() == Some(path.as_str()) {
                        self.load_file(path);
                    }
                }
                Loaded::OfficeSaved { path, ok, message } => {
                    if ok && self.file_selected.as_deref() == Some(path.as_str()) {
                        if let Some(preview) = &mut self.file_preview {
                            preview.mark_office_clean();
                        }
                    }
                    if ok {
                        self.toasts.success(&self.ctx, message);
                    } else {
                        self.toasts.danger(&self.ctx, message);
                    }
                }
                Loaded::FilesFailed {
                    project_id,
                    path,
                    error,
                } => {
                    if self.current_project().as_deref() != Some(project_id.as_str()) {
                        continue;
                    }
                    if self.file_selected.as_deref() == Some(path.as_str()) {
                        self.file_loading = false;
                        self.file_error = Some(error);
                    } else if file_path_root(&path) == file_path_root(&self.files_path) {
                        self.files_dir_loading.remove(&path);
                        if self.files_path == path {
                            self.files_loading = false;
                            self.files_error = Some(error);
                        } else {
                            self.files_dir_errors.insert(path, error);
                        }
                    }
                }
                Loaded::SidebarChanged { message } => {
                    self.sidebar_busy.clear();
                    self.toasts.success(&self.ctx, message);
                    self.refresh_sessions();
                }
                Loaded::SidebarFailed { id, error } => {
                    self.sidebar_busy.remove(&id);
                    self.toasts.danger(&self.ctx, error);
                }
                Loaded::Changes {
                    project_id,
                    changes,
                } => {
                    if self.current_project().as_deref() == Some(project_id.as_str()) {
                        self.changes = Some(changes);
                        self.changes_loading = false;
                        self.changes_error = None;
                    }
                }
                Loaded::Diff {
                    project_id,
                    path,
                    staged,
                    diff,
                } => {
                    if self.current_project().as_deref() == Some(project_id.as_str())
                        && self.diff_target.as_ref() == Some(&(path.clone(), staged))
                    {
                        self.diff_view = Some(DiffView::from_patch(
                            &diff.patch,
                            Language::from_path(&path),
                        ));
                        self.diff = Some(diff);
                    }
                }
                Loaded::Environment(status) => {
                    self.env_status = Some(status);
                }
                Loaded::ChangesFailed { error } => {
                    self.changes_loading = false;
                    self.changes_error = Some(error);
                }
                Loaded::PendingFailed { error, restore } => {
                    self.pending_busy.clear();
                    if let Some(text) = restore {
                        if self.draft.is_empty() {
                            self.draft = text;
                        }
                    }
                    self.toasts.danger(&self.ctx, error);
                }
                Loaded::ApprovalDone {
                    id,
                    approved,
                    scope,
                } => {
                    self.busy_actions.remove(&id);
                    self.decided_approvals.insert(id.clone());
                    self.approval_results.insert(id, (approved, scope));
                    self.toasts.success(&self.ctx, t!("审批已提交"));
                }
                Loaded::AskDone { id, answer } => {
                    self.busy_actions.remove(&id);
                    self.answered_asks.insert(id.clone());
                    self.answers.insert(id, answer);
                    self.toasts.success(&self.ctx, t!("回答已提交"));
                }
                Loaded::ActionFailed { id, error } => {
                    self.busy_actions.remove(&id);
                    self.toasts.danger(&self.ctx, error);
                }
                Loaded::Sent => {
                    self.sending = false;
                    self.attachments.clear();
                    self.toasts.success(&self.ctx, t!("已发送，等待实时事件"));
                }
                Loaded::SendFailed { text, error } => {
                    self.sending = false;
                    if self.draft.is_empty() {
                        self.draft = text;
                    }
                    self.error = Some(error.clone());
                    self.toasts.danger(&self.ctx, error);
                }
                Loaded::SessionsFailed(error) => {
                    self.loading_sessions = false;
                    self.error = Some(error.clone());
                    if self.auto_poll
                        && self.sessions.is_empty()
                        && self.sessions_retry_count < SESSIONS_STARTUP_RETRY_ATTEMPTS
                    {
                        // The backend is usually still starting; retry quietly
                        // and show the toast only once, not on every attempt.
                        if self.sessions_retry_count == 0 {
                            self.toasts.danger(&self.ctx, error);
                        }
                        self.sessions_retry_count += 1;
                        self.sessions_retry_at =
                            Some(Instant::now() + SESSIONS_STARTUP_RETRY_DELAY);
                    } else {
                        self.toasts.danger(&self.ctx, error);
                    }
                }
                Loaded::Error(error) => {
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
            "updater.check" => self.check_updates(),
            "native.inspector" => {
                if self.inspector_open && self.right_tab == TAB_INSPECTOR {
                    self.inspector_open = false;
                    self.right_maximized = false;
                } else {
                    self.open_right_tab(TAB_INSPECTOR);
                }
            }
            "theme.toggle" => {
                let scheme = if self.theme_dark {
                    crate::prefs::ColorScheme::Light
                } else {
                    crate::prefs::ColorScheme::Dark
                };
                self.set_scheme(scheme);
            }
            "theme.default-dark" => {
                self.theme_scheme = crate::prefs::ColorScheme::Dark;
                self.set_theme(DEFAULT_THEME, true);
            }
            "theme.default-light" => {
                self.theme_scheme = crate::prefs::ColorScheme::Light;
                self.set_theme(DEFAULT_THEME, false);
            }
            "module.sessions" => self.open_module(Module::Sessions),
            "module.workers" => self.open_module(Module::Workers),
            "module.knowledge" => self.open_module(Module::Knowledge),
            "module.skills" => self.open_module(Module::Skills),
            "module.plugins" => self.open_module(Module::Plugins),
            "module.mcp" => self.open_module(Module::Mcp),
            "module.automations" => self.open_module(Module::Automations),
            "module.usage" => self.open_module(Module::Usage),
            "module.settings" => self.open_module(Module::Settings),
            _ => {}
        }
    }

    fn set_session_archived(&mut self, id: String, archived: bool) {
        if self.sidebar_busy.contains(&id) {
            return;
        }
        if !self.network {
            self.sessions.retain(|session| session.id != id);
            if self.selected.as_deref() == Some(id.as_str()) {
                self.selected = None;
                if let Some(first) = self.sessions.first().map(|session| session.id.clone()) {
                    self.select_session(first);
                }
            }
            self.toasts.success(&self.ctx, t!("会话已归档（演示数据）"));
            return;
        }
        self.sidebar_busy.insert(id.clone());
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.set_session_archived(&id, archived) {
                Ok(()) => Loaded::SidebarChanged {
                    message: if archived {
                        t!("会话已归档")
                    } else {
                        t!("已取消归档")
                    }
                    .to_owned(),
                },
                Err(error) => Loaded::SidebarFailed { id, error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn delete_session(&mut self, id: String) {
        if self.sidebar_busy.contains(&id) {
            return;
        }
        if !self.network {
            self.sessions.retain(|session| session.id != id);
            if self.selected.as_deref() == Some(id.as_str()) {
                self.selected = None;
                if let Some(first) = self.sessions.first().map(|session| session.id.clone()) {
                    self.select_session(first);
                }
            }
            self.toasts.success(&self.ctx, t!("会话已删除（演示数据）"));
            return;
        }
        self.sidebar_busy.insert(id.clone());
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.delete_session(&id) {
                Ok(()) => Loaded::SidebarChanged {
                    message: t!("会话已删除").to_owned(),
                },
                Err(error) => Loaded::SidebarFailed { id, error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn rename_project(&mut self, id: String, name: String) {
        if self.sidebar_busy.contains(&id) {
            return;
        }
        if !self.network {
            if let Some(project) = self.projects.iter_mut().find(|project| project.id == id) {
                project.name = name;
            }
            self.toasts
                .success(&self.ctx, t!("项目已重命名（演示数据）"));
            return;
        }
        self.sidebar_busy.insert(id.clone());
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.rename_project(&id, &name) {
                Ok(()) => Loaded::SidebarChanged {
                    message: t!("项目已重命名").to_owned(),
                },
                Err(error) => Loaded::SidebarFailed { id, error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn delete_project(&mut self, id: String) {
        if self.sidebar_busy.contains(&id) {
            return;
        }
        if !self.network {
            self.projects.retain(|project| project.id != id);
            self.sessions
                .retain(|session| session.project_id.as_deref() != Some(id.as_str()));
            if self
                .selected
                .as_deref()
                .is_some_and(|selected| !self.sessions.iter().any(|session| session.id == selected))
            {
                self.selected = None;
                if let Some(first) = self.sessions.first().map(|session| session.id.clone()) {
                    self.select_session(first);
                }
            }
            self.toasts.success(&self.ctx, t!("项目已删除（演示数据）"));
            return;
        }
        self.sidebar_busy.insert(id.clone());
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.delete_project(&id) {
                Ok(()) => Loaded::SidebarChanged {
                    message: t!("项目已删除").to_owned(),
                },
                Err(error) => Loaded::SidebarFailed { id, error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn effective_model(&self) -> String {
        let base = split_model_effort(&self.send_model).0;
        if self.effort == "off" || base.is_empty() {
            base
        } else {
            format!("{base}/{}", self.effort)
        }
    }

    fn summon_prefix(&mut self) -> String {
        let mut prefix = String::new();
        if !self.summon_skills.is_empty() {
            let mut lines = Vec::new();
            for id in &self.summon_skills {
                let name = self
                    .skills
                    .value()
                    .and_then(|skills| skills.iter().find(|skill| &skill.id == id))
                    .map(|skill| {
                        if skill.name.is_empty() {
                            skill.id.clone()
                        } else {
                            skill.name.clone()
                        }
                    })
                    .unwrap_or_else(|| id.clone());
                lines.push(crate::i18n::fill(
                    t!("使用「{name}」技能完成以下任务。"),
                    &[("name", name.to_owned())],
                ));
            }
            prefix.push_str(&format!(
                "{}\n请先 read_skill 加载该技能说明，再执行。\n\n",
                lines.join("\n")
            ));
        }
        if self.summon_experts.is_empty() {
            return prefix;
        }
        let mut lines = Vec::new();
        for id in &self.summon_experts {
            let name = self
                .agents
                .iter()
                .find(|agent| &agent.id == id)
                .map(|agent| {
                    if agent.name.is_empty() {
                        agent.id.clone()
                    } else {
                        agent.name.clone()
                    }
                })
                .unwrap_or_else(|| id.clone());
            lines.push(format!(
                "请用 delegate_agent(agent_id={id}) 委派「{name}」；goal 写清意图，勿代做。"
            ));
        }
        format!("{}\n\n", lines.join("\n"))
    }

    fn ensure_composer_skills(&mut self) {
        if self.network {
            let api = self.api.clone();
            let ctx = self.ctx.clone();
            self.skills.ensure(&ctx, move || api.get_json("/skills"));
        } else if self.skills.value().is_none() {
            self.skills.set(vec![
                crate::modules::dto::Skill {
                    id: "brainstorming".to_owned(),
                    name: "brainstorming".to_owned(),
                    description: "Clarify intent before building.".to_owned(),
                    ..Default::default()
                },
                crate::modules::dto::Skill {
                    id: "white-model-previz".to_owned(),
                    name: "white-model-previz".to_owned(),
                    description: "Blender blockout previz.".to_owned(),
                    ..Default::default()
                },
            ]);
        }
    }

    fn attach_thumb(
        &mut self,
        ctx: &Context,
        attachment: &Attachment,
    ) -> Option<egui::TextureHandle> {
        if let Some(texture) = self.attach_thumbs.get(&attachment.name) {
            return Some(texture.clone());
        }
        let bytes = crate::attach::decode_base64(&attachment.data).ok()?;
        let image = image::load_from_memory(&bytes).ok()?;
        let rgba = image.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let color_image = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
        let texture = ctx.load_texture(
            format!("attach-{}", attachment.name),
            color_image,
            egui::TextureOptions::LINEAR,
        );
        self.attach_thumbs
            .insert(attachment.name.clone(), texture.clone());
        Some(texture)
    }

    fn attachment_payloads(&self) -> Vec<AttachmentPayload> {
        self.attachments
            .iter()
            .map(|attachment| AttachmentPayload {
                kind: "image".to_owned(),
                name: attachment.name.clone(),
                mime_type: attachment.mime.clone(),
                data: attachment.data.clone(),
            })
            .collect()
    }

    fn add_attachment(&mut self, path: &str) {
        match Attachment::from_path(path) {
            Ok(attachment) => {
                let duplicate = self.attachments.iter().any(|existing| {
                    existing.name == attachment.name && existing.data == attachment.data
                });
                if duplicate {
                    self.attach_error = Some(t!("「{}」已经添加").replace("{}", &attachment.name));
                    return;
                }
                self.toasts
                    .success(&self.ctx, t!("已添加 {}").replace("{}", &attachment.name));
                self.attachments.push(attachment);
                self.attach_error = None;
                self.attach_open = false;
                self.attach_path.clear();
            }
            Err(error) => self.attach_error = Some(error),
        }
    }

    fn load_settings(&mut self) {
        if self.settings_loading {
            return;
        }
        self.settings_error = None;
        if !self.network {
            self.model_providers = demo_model_providers();
            self.model_secret_storage = Some(crate::api::SecretStorageStatusDto {
                backend: "system-keychain".into(),
                fallback: false,
                pending_migration: 0,
            });
            let catalog = self
                .model_providers
                .iter()
                .map(|provider| crate::api::CatalogProviderDto {
                    id: provider.catalog_provider_id.clone(),
                    name: provider.name.clone(),
                    model_count: provider.models.len(),
                    auth_methods: vec![crate::api::ProviderAuthMethodDto {
                        id: "api-key".into(),
                        kind: "api_key".into(),
                        label: "API Key".into(),
                        description: t!("密钥仅加密保存在 Work 后端。").into(),
                        available: true,
                        ..Default::default()
                    }],
                })
                .collect::<Vec<_>>();
            self.provider_catalog = catalog;
            self.settings_loading = false;
            self.settings_loaded = true;
            return;
        }
        self.settings_loading = true;
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.model_provider_settings() {
                Ok((configs, secret_storage)) => Loaded::Settings {
                    configs,
                    secret_storage,
                },
                Err(error) => Loaded::SettingsFailed { error },
            };
            let _ = tx.send(message);
            match api.model_catalog() {
                Ok(catalog) => {
                    let _ = tx.send(Loaded::ModelCatalog { catalog });
                }
                Err(error) => {
                    let _ = tx.send(Loaded::SettingsFailed { error });
                }
            }
            ctx.request_repaint();
        });
    }

    fn create_project(&mut self) {
        let name = self.project_name.trim().to_owned();
        if name.is_empty() || self.project_busy {
            return;
        }
        let directory = self.project_directory.trim().to_owned();
        let accessible_directories = self
            .project_accessible_directories
            .iter()
            .map(|directory| AccessibleDirectoryDto {
                id: directory.id.trim().to_owned(),
                alias: directory.alias.trim().to_owned(),
                path: directory.path.trim().to_owned(),
                description: directory.description.trim().to_owned(),
                access: directory.access.trim().to_owned(),
            })
            .collect::<Vec<_>>();
        self.project_busy = true;
        if !self.network {
            let id = format!("proj-demo-{}", self.projects.len() + 1);
            let project = ProjectDto {
                id,
                name,
                directory: if directory.is_empty() {
                    "/tmp/demo-project".to_owned()
                } else {
                    directory
                },
                accessible_directories,
                created_at: None,
            };
            self.projects.push(project.clone());
            self.project_busy = false;
            self.project_open = false;
            self.expanded_projects.insert(project.id.clone());
            self.toasts.success(&self.ctx, t!("已创建项目（演示数据）"));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.create_project(&name, &directory, &accessible_directories) {
                Ok(project) => Loaded::ProjectCreated { project },
                Err(error) => Loaded::ProjectFailed { error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn show_sidebar_dialogs(&mut self, ctx: &Context) {
        self.provider_dialog_ui(ctx);
        if let Some((_id, name)) = self.session_rename.as_mut() {
            let mut open = true;
            let mut save = false;
            let mut cancel = false;
            danmo_ui::widgets::Dialog::new("native-session-rename", t!("重命名会话"))
                .width(380.0)
                .show(ctx, &mut open, |ui| {
                    TextInput::new(name).label(t!("名称")).show(ui);
                    ui.add_space(12.0);
                    match crate::widgets::dialog_footer(
                        ui,
                        t!("取消"),
                        t!("保存"),
                        !name.trim().is_empty(),
                        false,
                        false,
                    ) {
                        crate::widgets::DialogAction::Cancel => cancel = true,
                        crate::widgets::DialogAction::Confirm => save = true,
                        crate::widgets::DialogAction::None => {}
                    }
                });
            if cancel || !open {
                self.session_rename = None;
            } else if save {
                let (id, name) = self.session_rename.take().unwrap();
                if let Some(session) = self.sessions.iter_mut().find(|s| s.id == id) {
                    session.title = name.clone();
                }
                if self.network {
                    let api = self.api.clone();
                    let tx = self.tx.clone();
                    let ctx = self.ctx.clone();
                    std::thread::spawn(move || {
                        let result = api.patch_session(&id, serde_json::json!({ "title": name }));
                        let message = match result {
                            Ok(()) => Loaded::Toast {
                                success: true,
                                message: t!("已重命名").to_owned(),
                            },
                            Err(error) => Loaded::Toast {
                                success: false,
                                message: error,
                            },
                        };
                        let _ = tx.send(message);
                        ctx.request_repaint();
                    });
                } else {
                    self.toasts.success(&self.ctx, t!("已重命名（演示数据）"));
                }
            }
        }
        if self.attach_open {
            let mut open = self.attach_open;
            let mut add = false;
            let mut cancel = false;
            danmo_ui::widgets::Dialog::new("native-add-attachment", t!("添加图片附件"))
                .width(460.0)
                .show(ctx, &mut open, |ui| {
                    ui.label(
                        RichText::new(t!("图片路径"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(ctx.danmo_theme().palette.label_secondary),
                    );
                    ui.add_space(4.0);
                    let mut pick = false;
                    field_row(
                        ui,
                        |ui| {
                            TextInput::new(&mut self.attach_path)
                                .accessible_name(t!("图片路径"))
                                .hint("/Users/me/Pictures/screenshot.png")
                                .show(ui)
                        },
                        |ui| {
                            pick = Button::new(t!("选择文件…")).show(ui).clicked();
                        },
                    );
                    if pick {
                        if let Some(file) = rfd::FileDialog::new()
                            .add_filter("images", &["png", "jpg", "jpeg", "webp", "gif"])
                            .pick_file()
                        {
                            self.attach_path = file.to_string_lossy().to_string();
                        }
                    }
                    if let Some(error) = &self.attach_error {
                        ui.add_space(6.0);
                        Notice::danger(t!("无法添加附件"))
                            .body(error.as_str())
                            .show(ui);
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(t!(
                            "支持 png / jpg / webp / gif；也可以直接把图片拖进窗口。"
                        ))
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .color(ctx.danmo_theme().palette.label_tertiary),
                    );
                    ui.add_space(12.0);
                    match crate::widgets::dialog_footer(
                        ui,
                        t!("取消"),
                        t!("添加"),
                        !self.attach_path.trim().is_empty(),
                        false,
                        false,
                    ) {
                        crate::widgets::DialogAction::Cancel => cancel = true,
                        crate::widgets::DialogAction::Confirm => add = true,
                        crate::widgets::DialogAction::None => {}
                    }
                });
            if cancel || !open {
                self.attach_open = false;
                self.attach_error = None;
            } else if add {
                let path = self.attach_path.clone();
                self.add_attachment(&path);
            }
        }

        if self.project_open {
            let mut open = self.project_open;
            let mut create = false;
            let mut cancel = false;
            let mut add_accessible = false;
            let mut browse_accessible = None;
            let mut remove_accessible = None;
            danmo_ui::widgets::Dialog::new("native-new-project", t!("新建项目"))
                .width(560.0)
                .show(ctx, &mut open, |ui| {
                    TextInput::new(&mut self.project_name)
                        .label(t!("项目名称"))
                        .hint(t!("例如 danmo-work"))
                        .show(ui);
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(t!("主目录"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(ctx.danmo_theme().palette.label_secondary),
                    );
                    ui.add_space(4.0);
                    let mut browse = false;
                    field_row(
                        ui,
                        |ui| {
                            TextInput::new(&mut self.project_directory)
                                .accessible_name(t!("主目录"))
                                .hint(t!("留空则使用应用数据目录"))
                                .show(ui)
                        },
                        |ui| {
                            browse = Button::new(t!("浏览…")).show(ui).clicked();
                        },
                    );
                    if browse {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            self.project_directory = dir.to_string_lossy().to_string();
                        }
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(t!("目录必须可读写；留空时由后端创建默认目录。"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(ctx.danmo_theme().palette.label_tertiary),
                    );
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(t!("可访问目录"))
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Body))
                                .color(ctx.danmo_theme().palette.label_primary),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            add_accessible = Button::new(t!("添加可访问目录"))
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked();
                        });
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(t!("默认只读，不影响主目录"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(ctx.danmo_theme().palette.label_tertiary),
                    );
                    if !self.project_accessible_directories.is_empty() {
                        ui.add_space(8.0);
                        ScrollArea::vertical()
                            .id_salt("native-new-project-accessible-directories")
                            .max_height(280.0)
                            .show(ui, |ui| {
                                for (index, directory) in
                                    self.project_accessible_directories.iter_mut().enumerate()
                                {
                                    let number = (index + 1).to_string();
                                    let title = crate::i18n::fill(
                                        t!("可访问目录 {index}"),
                                        &[("index", number.clone())],
                                    );
                                    let path_label = crate::i18n::fill(
                                        t!("可访问目录 {index} 路径"),
                                        &[("index", number.clone())],
                                    );
                                    let remove_label = crate::i18n::fill(
                                        t!("移除可访问目录 {index}"),
                                        &[("index", number)],
                                    );
                                    egui::Frame::new()
                                        .fill(ctx.danmo_theme().palette.surface_inset)
                                        .corner_radius(egui::CornerRadius::same(
                                            ctx.danmo_theme().radius.button,
                                        ))
                                        .inner_margin(Margin::same(10))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(title)
                                                        .font(
                                                            danmo_ui::theme(ui.ctx())
                                                                .font_id(TextRole::Caption),
                                                        )
                                                        .color(
                                                            ctx.danmo_theme()
                                                                .palette
                                                                .label_secondary,
                                                        ),
                                                );
                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        if crate::widgets::row_danger(
                                                            Icon::Trash,
                                                            &remove_label,
                                                        )
                                                        .show(ui)
                                                        .clicked()
                                                        {
                                                            remove_accessible = Some(index);
                                                        }
                                                    },
                                                );
                                            });
                                            ui.add_space(6.0);
                                            let mut browse = false;
                                            field_row(
                                                ui,
                                                |ui| {
                                                    TextInput::new(&mut directory.path)
                                                        .accessible_name(&path_label)
                                                        .hint(t!("目录路径"))
                                                        .show(ui)
                                                },
                                                |ui| {
                                                    browse = Button::new(t!("浏览…"))
                                                        .size(ControlSize::Small)
                                                        .show(ui)
                                                        .clicked();
                                                },
                                            );
                                            if browse {
                                                browse_accessible = Some(index);
                                            }
                                            ui.add_space(8.0);
                                            ui.horizontal(|ui| {
                                                TextInput::new(&mut directory.alias)
                                                    .label(t!("别名"))
                                                    .hint("docs")
                                                    .show(ui);
                                                let access_options = [
                                                    ("read_only".to_owned(), t!("只读")),
                                                    ("read_write".to_owned(), t!("可读写")),
                                                ];
                                                let salt = format!("native-project-access-{index}");
                                                Select::new(
                                                    &salt,
                                                    &mut directory.access,
                                                    &access_options,
                                                )
                                                .label(t!("访问权限"))
                                                .width(132.0)
                                                .show(ui);
                                            });
                                            ui.add_space(8.0);
                                            TextInput::new(&mut directory.description)
                                                .label(t!("描述（可选）"))
                                                .hint(t!("说明这个目录的用途"))
                                                .show(ui);
                                        });
                                    ui.add_space(8.0);
                                }
                            });
                    }
                    ui.add_space(4.0);
                    match crate::widgets::dialog_footer(
                        ui,
                        t!("取消"),
                        t!("创建"),
                        !self.project_name.trim().is_empty() && !self.project_busy,
                        false,
                        self.project_busy,
                    ) {
                        crate::widgets::DialogAction::Cancel => cancel = true,
                        crate::widgets::DialogAction::Confirm => create = true,
                        crate::widgets::DialogAction::None => {}
                    }
                });
            if let Some(index) = remove_accessible {
                self.project_accessible_directories.remove(index);
            }
            if let Some(index) = browse_accessible {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    self.project_accessible_directories[index].path =
                        dir.to_string_lossy().to_string();
                }
            }
            if add_accessible {
                self.project_accessible_directories
                    .push(AccessibleDirectoryDto::default());
            }
            if create {
                self.create_project();
            } else if cancel || !open {
                self.project_open = false;
                self.project_busy = false;
            }
        }

        if self.rename_open {
            let mut open = self.rename_open;
            let mut save = false;
            let mut cancel = false;
            danmo_ui::widgets::Dialog::new("native-rename-project", t!("重命名项目"))
                .width(360.0)
                .show(ctx, &mut open, |ui| {
                    TextInput::new(&mut self.rename_name)
                        .label(t!("项目名称"))
                        .show(ui);
                    ui.add_space(12.0);
                    match crate::widgets::dialog_footer(
                        ui,
                        t!("取消"),
                        t!("保存"),
                        !self.rename_name.trim().is_empty(),
                        false,
                        false,
                    ) {
                        crate::widgets::DialogAction::Cancel => cancel = true,
                        crate::widgets::DialogAction::Confirm => save = true,
                        crate::widgets::DialogAction::None => {}
                    }
                });
            if save {
                let name = self.rename_name.trim().to_owned();
                if let Some(id) = self.rename_target.take() {
                    self.rename_project(id, name);
                }
                self.rename_open = false;
            } else if cancel || !open {
                self.rename_open = false;
                self.rename_target = None;
            }
        }

        if self.delete_open {
            let (title, message) = match &self.delete_target {
                Some(DeleteTarget::Project { name, .. }) => (
                    t!("删除项目"),
                    crate::i18n::fill(
                        t!("删除项目「{name}」及其会话？此操作不可恢复。"),
                        &[("name", name.to_owned())],
                    ),
                ),
                Some(DeleteTarget::Session { title, .. }) => (
                    t!("删除会话"),
                    crate::i18n::fill(
                        t!("删除会话「{title}」？此操作不可恢复。"),
                        &[("title", title.to_owned())],
                    ),
                ),
                None => (t!("删除"), String::new()),
            };
            let mut open = self.delete_open;
            let confirmed = danmo_ui::widgets::confirm(
                ctx,
                "native-delete-target",
                &mut open,
                title,
                message.as_str(),
                t!("删除"),
                crate::i18n::tr("取消"),
                true,
            );
            if confirmed {
                match self.delete_target.take() {
                    Some(DeleteTarget::Project { id, .. }) => self.delete_project(id),
                    Some(DeleteTarget::Session { id, .. }) => self.delete_session(id),
                    None => {}
                }
            }
            self.delete_open = open;
            if !open {
                self.delete_target = None;
            }
        }
    }

    fn titlebar_height() -> f32 {
        if cfg!(target_os = "windows") {
            40.0
        } else {
            52.0
        }
    }

    fn titlebar_drag(ui: &mut egui::Ui, id: &'static str) {
        let rect = ui.max_rect();
        let drag = ui.interact(rect, ui.scope_id().with(id), egui::Sense::click_and_drag());
        if drag.dragged() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            let maximized = ui
                .ctx()
                .input(|input| input.viewport().maximized.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }
    }

    fn leading_window_controls(ui: &mut egui::Ui) -> Option<egui::ViewportCommand> {
        let mut window_action = None;
        // macOS keeps its native traffic lights over this row. Linux draws
        // the same controls; Windows keeps its caption buttons on the right.
        if cfg!(target_os = "macos") {
            let fullscreen = ui
                .ctx()
                .input(|input| input.viewport().fullscreen.unwrap_or(false));
            ui.add_space(macos_titlebar_leading_inset(fullscreen));
        } else if cfg!(not(target_os = "windows")) {
            ui.add_space(12.0);
            window_action = crate::widgets::traffic_lights(ui);
            ui.add_space(10.0);
        } else {
            ui.add_space(8.0);
        }
        window_action
    }

    /// Full-height rail header: traffic-light clearance and the collapse control.
    fn rail_header(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let height = Self::titlebar_height();
        let (rect, _) = ui.allocate_exact_size(
            egui::Vec2::new(ui.available_width(), height),
            egui::Sense::hover(),
        );
        let mut header = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        Self::titlebar_drag(&mut header, "native-rail-header-drag");
        if !self.rail_material_active() {
            header
                .painter()
                .rect_filled(rect, egui::CornerRadius::ZERO, theme.palette.bg_elevated);
        }
        let mut window_action = None;
        header.horizontal_centered(|ui| {
            if let Some(action) = Self::leading_window_controls(ui) {
                window_action = Some(action);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(8.0);
                if IconButton::new(Icon::Sidebar, t!("收起左面板"))
                    .size(ControlSize::Medium)
                    .shortcut(Keybinding::key(egui::Key::B).command())
                    .show(ui)
                    .clicked()
                {
                    self.rail_toggle_requested = true;
                    ui.ctx().request_repaint();
                }
            });
        });
        if let Some(command) = window_action {
            ui.ctx().send_viewport_cmd(command);
        }
    }

    /// Windows caption buttons, drawn on whichever chrome row reaches the
    /// window's trailing edge.
    fn windows_caption_buttons(ui: &mut egui::Ui, theme: &Theme) -> Option<egui::ViewportCommand> {
        if !cfg!(target_os = "windows") {
            return None;
        }
        let maximized = ui
            .ctx()
            .input(|input| input.viewport().maximized.unwrap_or(false));
        let is_fullscreen = ui
            .ctx()
            .input(|input| input.viewport().fullscreen.unwrap_or(false));
        ui.spacing_mut().item_spacing.x = 0.0;
        let mut window_action = None;
        if caption_button(ui, theme, Icon::Close, t!("关闭窗口"), true) {
            window_action = Some(egui::ViewportCommand::Close);
        }
        if caption_button(
            ui,
            theme,
            Icon::ExternalLink,
            if is_fullscreen {
                t!("退出全屏")
            } else {
                t!("全屏")
            },
            false,
        ) {
            window_action = Some(egui::ViewportCommand::Fullscreen(!is_fullscreen));
        }
        if caption_button(
            ui,
            theme,
            Icon::Square,
            if maximized {
                t!("还原窗口")
            } else {
                t!("最大化窗口")
            },
            false,
        ) {
            window_action = Some(egui::ViewportCommand::Maximized(!maximized));
        }
        if caption_button(ui, theme, Icon::Minus, t!("最小化窗口"), false) {
            window_action = Some(egui::ViewportCommand::Minimized(true));
        }
        window_action
    }

    /// Content toolbar to the right of an open rail. When the rail is closed,
    /// this row also carries the window controls and the expand button.
    fn titlebar(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        rail_open: bool,
        owns_window_trailing_edge: bool,
    ) {
        let palette = theme.palette;
        let rect = ui.max_rect();
        Self::titlebar_drag(ui, "native-titlebar-drag");
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::ZERO, palette.bg_elevated);

        let mut activate: Option<String> = None;
        let mut close_tab: Option<String> = None;
        let mut close_compose = false;
        let mut new_tab = false;
        let mut toggle_rail = false;
        let mut toggle_panel = false;
        let macos = cfg!(target_os = "macos");
        let mut window_action: Option<egui::ViewportCommand> = None;

        ui.horizontal_centered(|ui| {
            if rail_open {
                ui.add_space(8.0);
            } else {
                if let Some(action) = Self::leading_window_controls(ui) {
                    window_action = Some(action);
                }
                if IconButton::new(Icon::Sidebar, t!("展开左面板"))
                    .size(ControlSize::Medium)
                    .shortcut(Keybinding::key(egui::Key::B).command())
                    .show(ui)
                    .clicked()
                {
                    toggle_rail = true;
                }
                ui.add_space(4.0);
            }

            let tabs = self.tabs.clone();
            let compose_open = self.compose_open;
            let controls_w = if !owns_window_trailing_edge {
                72.0
            } else if macos {
                48.0
            } else if cfg!(target_os = "windows") {
                190.0
            } else {
                72.0
            };
            let tabs_max = (ui.available_width() - controls_w - 36.0).max(160.0);
            ScrollArea::horizontal()
                .id_salt("native-titlebar-tabs")
                .max_width(tabs_max)
                .auto_shrink([true, true])
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        for id in &tabs {
                            let session = self.sessions.iter().find(|session| &session.id == id);
                            let title = session
                                .map(|session| Self::session_title(session).to_owned())
                                .unwrap_or_else(|| id.clone());
                            let active =
                                self.selected.as_deref() == Some(id.as_str()) && !compose_open;
                            let (tone, _) = session
                                .map(|session| self.session_state_for(session))
                                .unwrap_or((Tone::Neutral, ""));
                            let mark = match tone {
                                Tone::Warning => TabMark::Dot(palette.warning),
                                Tone::Accent => TabMark::Dot(palette.accent),
                                Tone::Danger => TabMark::Dot(palette.danger),
                                _ => TabMark::None,
                            };
                            let chip = tab_chip(
                                ui,
                                theme,
                                active,
                                title.as_str(),
                                mark,
                                None,
                                t!("关闭标签"),
                                true,
                                TabStyle::Session,
                            );
                            if chip.clicked {
                                activate = Some(id.clone());
                            }
                            if chip.closed {
                                close_tab = Some(id.clone());
                            }
                        }
                        if compose_open {
                            let chip = tab_chip(
                                ui,
                                theme,
                                true,
                                t!("新会话"),
                                TabMark::Icon(Icon::Edit),
                                None,
                                t!("关闭标签"),
                                true,
                                TabStyle::Session,
                            );
                            if chip.closed {
                                close_compose = true;
                            }
                        }
                    });
                });
            if IconButton::new(Icon::Plus, t!("新会话"))
                .size(ControlSize::Medium)
                .shortcut(Keybinding::key(egui::Key::N).command())
                .show(ui)
                .clicked()
            {
                new_tab = true;
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(if cfg!(target_os = "windows") {
                    0.0
                } else {
                    8.0
                });
                if owns_window_trailing_edge && cfg!(target_os = "windows") {
                    if let Some(action) = Self::windows_caption_buttons(ui, theme) {
                        window_action = Some(action);
                    }
                    ui.add_space(8.0);
                }
                ToolbarGroup::new(t!("视图")).show(ui, |ui| {
                    if IconButton::new(Icon::Command, t!("命令面板"))
                        .size(ControlSize::Medium)
                        .shortcut(Keybinding::key(egui::Key::K).command())
                        .show(ui)
                        .clicked()
                    {
                        self.palette.toggle();
                    }
                    if !(self.right_maximized && self.inspector_open)
                        && IconButton::new(
                            Icon::PanelRight,
                            if self.inspector_open {
                                t!("收起右面板")
                            } else {
                                t!("展开右面板")
                            },
                        )
                        .size(ControlSize::Medium)
                        .shortcut(Keybinding::key(egui::Key::B).command().shift())
                        .show(ui)
                        .clicked()
                    {
                        toggle_panel = true;
                    }
                });
            });
        });

        if toggle_rail {
            self.rail_toggle_requested = true;
            ui.ctx().request_repaint();
        }
        if toggle_panel {
            let window_w = self.ctx.content_rect().width();
            let rail = if self.rail_collapsed { 0.0 } else { 200.0 };
            let narrow = window_w - rail < CENTER_PANEL_MIN_W + panel_floor();
            if narrow && self.inspector_open && !self.panel_keep_open {
                self.panel_keep_open = true;
            } else {
                self.inspector_open = !self.inspector_open;
                self.panel_keep_open = false;
            }
            if !self.inspector_open {
                self.right_maximized = false;
            }
        }
        if close_compose {
            self.cancel_compose();
        }
        if new_tab {
            self.new_session(None);
        }
        if let Some(id) = activate {
            self.select_session(id);
        }
        if let Some(id) = close_tab {
            self.tabs.retain(|tab| tab != &id);
            if self.selected.as_deref() == Some(id.as_str()) {
                if let Some(next) = self.tabs.last().cloned() {
                    self.selected = None;
                    self.select_session(next);
                } else {
                    self.selected = None;
                    self.new_session(None);
                }
            }
        }
        if let Some(command) = window_action {
            ui.ctx().send_viewport_cmd(command);
        }
        // Same edge as AppBar: the content toolbar sits on this line. The rail
        // is a full-height column, so its header does not repeat the rule.
        chrome_hairline(ui, rect, palette.border_hairline);
    }

    pub fn show_ui(&mut self, root: &mut egui::Ui) {
        if self.browser_window {
            if self.network {
                if self.browser_live.idle() {
                    if let Some(session) = self.selected.clone() {
                        self.browser_live.connect(self.api.base(), &session);
                    }
                }
                self.browser_live.poll();
            } else if self.browser_live.frame.is_none() {
                self.browser_live
                    .feed_demo_frame(crate::browser_live::demo_browser_frame());
            }
        } else if !self.browser_live.idle() {
            self.browser_live.disconnect();
        }
        let computer_active = self.computer_activity();
        if self.network && (self.computer_window || computer_active) {
            let due = self
                .env_poll_at
                .is_none_or(|at| at.elapsed() > std::time::Duration::from_secs(4));
            if due {
                self.env_poll_at = Some(std::time::Instant::now());
                let api = self.api.clone();
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    if let Ok(status) = api.environment_status() {
                        let _ = tx.send(Loaded::Environment(status));
                    }
                    ctx.request_repaint();
                });
            }
        }
        if self.computer_window {
            if let Some(status) = &self.env_status {
                if !status.novnc_url.is_empty() {
                    let join = if status.novnc_url.contains('?') {
                        "&"
                    } else {
                        "?"
                    };
                    let url = format!(
                        "{}{join}autoconnect=1&resize=scale&view_only=0",
                        status.novnc_url
                    );
                    if self.computer_url != url {
                        self.computer_url = url.clone();
                        self.computer_web = Some(danmo_webview::WebViewPanel::new(url));
                    }
                }
            }
        } else if self.computer_web.is_some() {
            self.computer_web = None;
            self.computer_url.clear();
        }
        let ctx = root.ctx().clone();
        #[cfg(not(target_os = "macos"))]
        window_resize_handles(&ctx);
        if !self.prefs_loaded {
            self.prefs_loaded = true;
            let prefs = crate::prefs::load();
            self.rail_collapsed = prefs.rail_collapsed;
            self.right_tabs = if prefs.right_tabs.is_empty() {
                vec![TAB_PLAN]
            } else {
                prefs.right_tabs.clone()
            };
            self.right_tabs.retain(|tab| *tab <= TAB_BROWSER);
            if self.right_tabs.is_empty() {
                self.right_tabs.push(TAB_PLAN);
            }
            self.right_tab = if self.right_tabs.contains(&prefs.right_tab) {
                prefs.right_tab
            } else {
                self.right_tabs[0]
            };
            self.inspector_open = prefs.panel_open;
            self.theme_id = "system-blue";
            self.theme_scheme =
                crate::prefs::ColorScheme::parse(prefs.theme_scheme.as_deref().unwrap_or("system"));
            self.theme_dark = Self::scheme_is_dark(self.theme_scheme, &ctx);
            self.theme_applied = None;
            self.sync_applied_theme(&ctx);
            self.zoom_percent = prefs.zoom_percent.clamp(50, 200);
            self.reduce_motion = prefs.reduce_motion;
            self.sidebar_material = prefs.sidebar_material;
            self.apply_zoom(&ctx);
            self.apply_reduce_motion(&ctx);
            self.traj_fold_tools = prefs.fold_tools;
            self.centre_width = prefs
                .centre_width
                .filter(|width| width.is_finite() && *width >= CENTER_PANEL_MIN_W)
                .or_else(|| {
                    prefs
                        .centre_widths
                        .get(&self.right_tab)
                        .copied()
                        .filter(|width| width.is_finite() && *width >= CENTER_PANEL_MIN_W)
                });
            self.prefs_saved = prefs;
        }
        self.drain();
        let dropped: Vec<std::path::PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        for path in dropped {
            if let Some(path) = path.to_str() {
                self.add_attachment(path);
            }
        }
        // SSE and visible animated widgets own repainting. A historical
        // tool.running event must not keep a completed session repainting forever.
        // Disconnected streams get exactly one wake-up for their retry deadline.
        if self.auto_poll && !self.loading_sessions {
            if let Some(at) = self.sessions_retry_at.take() {
                let now = Instant::now();
                if now >= at {
                    self.refresh_sessions();
                } else {
                    self.sessions_retry_at = Some(at);
                    ctx.request_repaint_after(at - now);
                }
            }
        }
        if self.auto_poll && self.selected.is_some() && !self.loading_session && !self.stream_alive
        {
            let retry_after = Duration::from_secs(2);
            let elapsed = self.last_stream_retry.elapsed();
            if elapsed >= retry_after {
                self.start_stream();
            } else {
                ctx.request_repaint_after(retry_after - elapsed);
            }
        }
        // Spinner widgets are time-based; keep them smooth only while a local
        // mutation is actually in flight. Running tool dots schedule themselves.
        if self.sending
            || self.compose_busy
            || !self.pending_busy.is_empty()
            || !self.busy_actions.is_empty()
        {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
            self.palette.toggle();
        }
        let registry = self.commands.clone();
        if let Some(id) = CommandPalette::new(&mut self.palette).show(&ctx, &registry) {
            self.handle_command(id.as_str());
        }
        if ctx.input_mut(|input| {
            input.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::M,
            )
        }) {
            if self.inspector_open {
                self.right_maximized = !self.right_maximized;
            } else {
                self.inspector_open = true;
                self.right_maximized = true;
            }
        }
        if ctx.input_mut(|input| {
            input.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::B,
            )
        }) {
            self.inspector_open = !self.inspector_open;
            if !self.inspector_open {
                self.right_maximized = false;
            }
        } else if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::B)) {
            self.rail_collapsed = !self.rail_collapsed;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::N)) {
            self.new_session(None);
            self.open_module(Module::Sessions);
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma)) {
            self.open_module(Module::Settings);
        }
        // Escape closes the right panel only when nothing else owns the key:
        // a dialog, the palette, an open menu or the slash picker must not
        // take the panel down with them.
        if ctx.input(|input| input.key_pressed(egui::Key::Escape))
            && self.inspector_open
            && !self.overlay_open()
            && !self.popup_open_last_frame
            && !self.slash_picker_open()
        {
            if self.right_maximized {
                self.right_maximized = false;
            } else {
                self.inspector_open = false;
            }
        }

        if self.theme_scheme == crate::prefs::ColorScheme::System {
            let dark = Self::scheme_is_dark(self.theme_scheme, &ctx);
            if dark != self.theme_dark {
                self.theme_dark = dark;
            }
        }
        self.sync_applied_theme(&ctx);
        self.sync_material(&ctx);
        let theme = self.effective_theme();
        let palette = theme.palette;
        let rail_tint = self.rail_material_active().then(|| {
            danmo_ui::core::SidebarMaterial::new(
                &theme,
                danmo_ui::core::SidebarMaterial::DEFAULT_STRENGTH,
            )
        });
        let rail_theme = rail_tint.map_or(theme, |material| material.theme(&theme));
        if rail_tint.is_none() {
            root.painter()
                .rect_filled(root.max_rect(), egui::CornerRadius::ZERO, palette.bg_page);
        }
        let shell_column = |fill| {
            WorkspacePane::new()
                .column(true)
                .fill(fill)
                .padding(8, 8)
                .frame(&theme)
        };

        let mut new_session_request: Option<Option<String>> = None;
        let mut new_project_request = false;
        let rail_width = 240.0;
        let mut pending_action: Option<PendingUiAction> = None;
        let mut plan_prefill: Option<String> = None;
        let mut file_action: Option<FileUiAction> = None;
        let mut changes_action: Option<ChangesUiAction> = None;
        // Slim overlay scrollbars like the reference scroller: a 4 pt pill in
        // an 8 pt gutter. egui uses `bar_width` as both the hit target and the
        // hover width, so the visible thumb goes 4 -> 6 rather than widening
        // to 10.
        {
            let style = root.style_mut();
            style.spacing.scroll.floating = true;
            style.spacing.scroll.floating_width = 4.0;
            style.spacing.scroll.bar_width = 6.0;
            style.spacing.scroll.bar_inner_margin = 2.0;
            style.spacing.scroll.bar_outer_margin = 0.0;
        }
        let collapsed_rail = egui::Panel::left("native-sessions-rail")
            .show_separator_line(false)
            .frame(shell_column(palette.bg_elevated))
            .exact_size(0.0)
            .resizable(false)
            .max_size(0.0);
        let expanded_rail = egui::Panel::left("native-sessions")
            .show_separator_line(true)
            .frame(
                WorkspacePane::new()
                    .column(true)
                    .fill(if self.rail_material_active() {
                        egui::Color32::TRANSPARENT
                    } else {
                        palette.bg_elevated
                    })
                    .padding(0, 0)
                    .frame(&theme),
            )
            .resizable(true)
            .default_size(rail_width)
            .min_size(200.0)
            .max_size(360.0);
        let window_w = ctx.content_rect().width();
        let panel_min = panel_floor();
        let sessions = self.module == Module::Sessions;
        let want_panel = sessions && self.inspector_open;
        // Keep the saved rail and panel choices. When the window cannot hold
        // the rail, the reading column and the right panel at their floors,
        // collapse the rail first, then hide the right panel.
        let rail_fits =
            window_w >= 200.0 + CENTER_PANEL_MIN_W + if want_panel { panel_min } else { 0.0 };
        let mut rail_expanded = !self.rail_collapsed && (rail_fits || self.rail_keep_open);
        let rail_used = if rail_expanded { 200.0 } else { 0.0 };
        let panel_fits = !sessions
            || window_w - rail_used >= CENTER_PANEL_MIN_W + panel_min
            || self.panel_keep_open;
        egui::Panel::show_switched(
            root,
            &mut rail_expanded,
            collapsed_rail,
            expanded_rail,
            |ui, expanded| {
                if !expanded {
                    return;
                }
                let theme = rail_theme;
                let palette = theme.palette;
                if let Some(material) = rail_tint {
                    ui.painter().rect_filled(
                        ui.max_rect(),
                        egui::CornerRadius::ZERO,
                        material.native_tint(),
                    );
                }
                danmo_ui::widgets::with_scoped_theme(ui, &theme, |ui| {
                    self.rail_header(ui, &theme);
                    egui::Frame::new()
                        .inner_margin(Margin {
                            left: 10,
                            right: 10,
                            top: theme.spacing.sm as i8,
                            bottom: theme.spacing.sm as i8,
                        })
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = theme.spacing.xxs;
                            let mut new_project_click = false;
                            // Read before the search field is drawn: a focused text field
                            // may consume the arrow keys while it lays out.
                            let sidebar_keys = ui.input(|input| {
                                (
                                    input.key_pressed(egui::Key::ArrowDown),
                                    input.key_pressed(egui::Key::ArrowUp),
                                    input.key_pressed(egui::Key::Enter),
                                )
                            });
                            let search_id = TextInput::new(&mut self.sidebar_filter)
                                .id_salt("native-sidebar-search")
                                .placeholder(t!("搜索会话或项目"))
                                .search(true)
                                .clearable(true)
                                .accessible_name(t!("搜索会话或项目"))
                                .show(ui)
                                .id;
                            self.sidebar_search_id = Some(search_id);
                            ui.add_space(theme.spacing.xs);
                            if rail_action_row(ui, &theme, Icon::Plus, t!("新建会话"), false)
                                .clicked()
                            {
                                new_session_request = Some(None);
                            }
                            if rail_action_row(ui, &theme, Icon::Plus, t!("新建项目"), false)
                                .clicked()
                            {
                                new_project_click = true;
                            }
                            if new_project_click {
                                new_project_request = true;
                            }
                            ui.add_space(theme.spacing.xs);

                            let list_height = (ui.available_height() - 47.0).max(120.0);
                            let mut clear_search_request = false;
                            ScrollArea::vertical()
                                .id_salt("native-session-list")
                                .auto_shrink([false, false])
                                .max_height(list_height)
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = theme.spacing.xxs;
                                    if self.loading_sessions && self.sessions.is_empty() {
                                        for _ in 0..5 {
                                            Skeleton::text().show(ui);
                                            ui.add_space(theme.spacing.xxs);
                                        }
                                    } else if self.sessions.is_empty() {
                                        Notice::warning(t!("还没有会话"))
                                            .body(t!("先创建一个会话。"))
                                            .show(ui);
                                        if Button::primary(t!("刷新")).show(ui).clicked() {
                                            self.refresh_sessions();
                                        }
                                    } else {
                                        let filter = self.sidebar_filter.trim().to_lowercase();
                                        let activity_states: HashMap<String, (Tone, &'static str)> =
                                            self.sessions
                                                .iter()
                                                .map(|session| {
                                                    (
                                                        session.id.clone(),
                                                        self.session_state_for(session),
                                                    )
                                                })
                                                .collect();
                                        let mut groups =
                                            session_groups(&self.sessions, &self.projects);
                                        if !filter.is_empty() {
                                            groups.retain_mut(|group| {
                                                if group.name.to_lowercase().contains(&filter) {
                                                    return true;
                                                }
                                                group.sessions.retain(|session| {
                                                    let title =
                                                        Self::session_title(session).to_lowercase();
                                                    title.contains(&filter)
                                                        || session
                                                            .content
                                                            .to_lowercase()
                                                            .contains(&filter)
                                                });
                                                !group.sessions.is_empty()
                                            });
                                        }
                                        if groups.is_empty() && !filter.is_empty() {
                                            ui.add_space(28.0);
                                            ui.vertical_centered(|ui| {
                                                ui.label(
                                                    RichText::new(t!("没有匹配的会话"))
                                                        .font(theme.font_id(TextRole::Nav))
                                                        .color(palette.label_secondary),
                                                );
                                                ui.add_space(2.0);
                                                ui.label(
                                                    RichText::new(t!("换个关键词试试"))
                                                        .font(theme.font_id(TextRole::Caption))
                                                        .color(palette.label_tertiary),
                                                );
                                                ui.add_space(8.0);
                                                if Button::new(t!("清除搜索"))
                                                    .variant(ButtonVariant::Ghost)
                                                    .size(ControlSize::Small)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    clear_search_request = true;
                                                }
                                            });
                                        }
                                        let mut clicked_session = None;
                                        let mut visible_sessions: Vec<String> = Vec::new();
                                        let mut toggle_project = None;
                                        let mut toggle_more = None;
                                        let mut rename_request: Option<(String, String)> = None;
                                        let mut delete_project_request: Option<(String, String)> =
                                            None;
                                        let mut archive_request: Option<String> = None;
                                        let mut session_rename_request: Option<(String, String)> =
                                            None;
                                        let mut delete_session_request: Option<(String, String)> =
                                            None;
                                        for group in &groups {
                                            // While searching, keep matching projects open so
                                            // hits are visible without manual expansion.
                                            let expanded = !filter.is_empty()
                                                || self.expanded_projects.contains(&group.id);
                                            let (rect, response) = ui.allocate_exact_size(
                                                egui::Vec2::new(
                                                    ui.available_width(),
                                                    spec::row::HEIGHT,
                                                ),
                                                egui::Sense::click(),
                                            );
                                            let row_hovered = response.hovered();
                                            if row_hovered {
                                                ui.painter().rect_filled(
                                                    rect,
                                                    egui::CornerRadius::same(theme.radius.row),
                                                    palette.surface_inset,
                                                );
                                            }
                                            let header_icon_color = if row_hovered {
                                                palette.label_primary
                                            } else {
                                                palette.label_tertiary
                                            };
                                            let icon_x = rect.left() + spec::row::PAD_X;
                                            Icon::Folder.paint(
                                                ui.painter(),
                                                egui::Rect::from_center_size(
                                                    egui::Pos2::new(icon_x + 8.0, rect.center().y),
                                                    egui::Vec2::splat(spec::control::ICON),
                                                ),
                                                header_icon_color,
                                            );
                                            let name_color = if row_hovered {
                                                palette.label_primary
                                            } else {
                                                palette.label_secondary
                                            };
                                            let name = crate::modules::ellipsized(
                                                ui,
                                                group.name.as_str(),
                                                theme.font_id(TextRole::Nav),
                                                name_color,
                                                rect.width() - spec::row::PAD_X - 24.0 - 44.0,
                                            );
                                            ui.painter().galley(
                                                egui::Pos2::new(
                                                    rect.left() + spec::row::PAD_X + 24.0,
                                                    rect.center().y - name.size().y / 2.0,
                                                ),
                                                name,
                                                name_color,
                                            );
                                            let icon = if expanded {
                                                Icon::ChevronDown
                                            } else {
                                                Icon::ChevronRight
                                            };
                                            icon.paint(
                                                ui.painter(),
                                                egui::Rect::from_center_size(
                                                    egui::Pos2::new(
                                                        rect.right() - 10.0,
                                                        rect.center().y,
                                                    ),
                                                    egui::Vec2::splat(12.0),
                                                ),
                                                if row_hovered {
                                                    palette.label_secondary
                                                } else {
                                                    palette.label_quaternary
                                                },
                                            );
                                            // Hover reveals a quick "new session here".
                                            let quick = egui::Rect::from_center_size(
                                                egui::Pos2::new(
                                                    rect.right() - 32.0,
                                                    rect.center().y,
                                                ),
                                                egui::Vec2::splat(22.0),
                                            );
                                            let quick_hovered = ui.ctx().input(|input| {
                                                input
                                                    .pointer
                                                    .hover_pos()
                                                    .is_some_and(|pos| quick.contains(pos))
                                            });
                                            if row_hovered || quick_hovered {
                                                let clicked =
                                                    egui::Area::new(ui.make_persistent_id((
                                                        "native-project-quick-new",
                                                        &group.id,
                                                    )))
                                                    .order(egui::Order::Foreground)
                                                    .fixed_pos(quick.min)
                                                    .constrain_to(ui.clip_rect())
                                                    .fade_in(false)
                                                    .show(ui.ctx(), |ui| {
                                                        crate::widgets::row_action(
                                                            Icon::Plus,
                                                            t!("在此项目新建会话"),
                                                        )
                                                        .show(ui)
                                                    })
                                                    .inner
                                                    .clicked();
                                                if clicked {
                                                    new_session_request =
                                                        Some(if group.id == "__none__" {
                                                            None
                                                        } else {
                                                            Some(group.id.clone())
                                                        });
                                                }
                                            }
                                            let response =
                                                response.on_hover_text(group.name.as_str());
                                            response.widget_info(|| {
                                                egui::WidgetInfo::selected(
                                                    egui::Role::Button,
                                                    true,
                                                    expanded,
                                                    group.name.clone(),
                                                )
                                            });
                                            if response.clicked() && filter.is_empty() {
                                                toggle_project = Some(group.id.clone());
                                            }
                                            let project_id = group.id.clone();
                                            let project_name = group.name.clone();
                                            response.context_menu(|ui| {
                                                if menu_item(
                                                    ui,
                                                    t!("新建会话"),
                                                    Some(Icon::Plus),
                                                    None,
                                                    true,
                                                )
                                                .clicked()
                                                {
                                                    new_session_request =
                                                        Some(if group.id == "__none__" {
                                                            None
                                                        } else {
                                                            Some(group.id.clone())
                                                        });
                                                }
                                                if menu_item(
                                                    ui,
                                                    t!("重命名项目"),
                                                    Some(Icon::TextBox),
                                                    None,
                                                    true,
                                                )
                                                .clicked()
                                                {
                                                    rename_request = Some((
                                                        project_id.clone(),
                                                        project_name.clone(),
                                                    ));
                                                }
                                                menu_separator(ui);
                                                if menu_item_danger(
                                                    ui,
                                                    t!("删除项目"),
                                                    Some(Icon::Trash),
                                                    None,
                                                    true,
                                                )
                                                .clicked()
                                                {
                                                    delete_project_request = Some((
                                                        project_id.clone(),
                                                        project_name.clone(),
                                                    ));
                                                }
                                            });
                                            if expanded {
                                                let guide_x = ui.cursor().left() + 8.0;
                                                let guide_top = ui.cursor().top() + 2.0;
                                                let inner = ui.indent(
                                                    ("native-project", group.id.as_str()),
                                                    |ui| {
                                                        let show_all = self
                                                            .expanded_sessions
                                                            .contains(&group.id);
                                                        let limit = if show_all {
                                                            group.sessions.len()
                                                        } else {
                                                            group.sessions.len().min(4)
                                                        };
                                                        for session in &group.sessions[..limit] {
                                                            let selected = self.selected.as_deref()
                                                                == Some(session.id.as_str());
                                                            let time = relative_time(
                                                                session.updated_at.as_deref(),
                                                            );
                                                            let (tone, _label) = activity_states
                                                                .get(&session.id)
                                                                .copied()
                                                                .unwrap_or((Tone::Neutral, ""));
                                                            let row = ListRow::new(
                                                                Self::session_title(session),
                                                            )
                                                            .sidebar(true)
                                                            .dot(tone)
                                                            .live(tone == Tone::Accent)
                                                            .trailing(time.as_str())
                                                            .selected(selected);
                                                            let response =
                                                                row.show(ui).on_hover_text(
                                                                    Self::session_title(session),
                                                                );
                                                            if response.clicked() {
                                                                clicked_session =
                                                                    Some(session.id.clone());
                                                            }
                                                            if selected && self.sidebar_keyboard_nav
                                                            {
                                                                // Keep the row the arrow keys just
                                                                // moved to inside the viewport.
                                                                response.scroll_to_me(Some(
                                                                    egui::Align::Center,
                                                                ));
                                                                self.sidebar_keyboard_nav = false;
                                                            }
                                                            visible_sessions
                                                                .push(session.id.clone());
                                                            let session_id = session.id.clone();
                                                            let session_title =
                                                                Self::session_title(session)
                                                                    .to_owned();
                                                            response.context_menu(|ui| {
                                                                if menu_item(
                                                                    ui,
                                                                    t!("重命名会话"),
                                                                    Some(Icon::TextBox),
                                                                    None,
                                                                    true,
                                                                )
                                                                .clicked()
                                                                {
                                                                    session_rename_request =
                                                                        Some((
                                                                            session_id.clone(),
                                                                            session_title.clone(),
                                                                        ));
                                                                }
                                                                if menu_item(
                                                                    ui,
                                                                    t!("归档会话"),
                                                                    Some(Icon::Folder),
                                                                    None,
                                                                    true,
                                                                )
                                                                .clicked()
                                                                {
                                                                    archive_request =
                                                                        Some(session_id.clone());
                                                                }
                                                                menu_separator(ui);
                                                                if menu_item_danger(
                                                                    ui,
                                                                    t!("删除会话"),
                                                                    Some(Icon::Trash),
                                                                    None,
                                                                    true,
                                                                )
                                                                .clicked()
                                                                {
                                                                    delete_session_request =
                                                                        Some((
                                                                            session_id.clone(),
                                                                            session_title.clone(),
                                                                        ));
                                                                }
                                                            });
                                                        }
                                                        if group.sessions.len() > 4 {
                                                            let (label, icon) = if show_all {
                                                                (
                                                                    t!("收起").to_owned(),
                                                                    Icon::ChevronUp,
                                                                )
                                                            } else {
                                                                (
                                                                    t!("显示更多（{}）").replace(
                                                                        "{}",
                                                                        &(group.sessions.len() - 4)
                                                                            .to_string(),
                                                                    ),
                                                                    Icon::ChevronDown,
                                                                )
                                                            };
                                                            if Button::new(label.as_str())
                                                                .icon(icon)
                                                                .variant(ButtonVariant::Ghost)
                                                                .size(ControlSize::Small)
                                                                .show(ui)
                                                                .clicked()
                                                            {
                                                                toggle_more =
                                                                    Some(group.id.clone());
                                                            }
                                                        }
                                                        if group.sessions.is_empty()
                                                            && Button::new(t!("开始第一个会话"))
                                                                .icon(Icon::Plus)
                                                                .variant(ButtonVariant::Ghost)
                                                                .size(ControlSize::Small)
                                                                .show(ui)
                                                                .clicked()
                                                        {
                                                            new_session_request =
                                                                Some(if group.id == "__none__" {
                                                                    None
                                                                } else {
                                                                    Some(group.id.clone())
                                                                });
                                                        }
                                                    },
                                                );
                                                let guide_bottom =
                                                    inner.response.rect.bottom() - 2.0;
                                                if guide_bottom > guide_top {
                                                    ui.painter().vline(
                                                        guide_x,
                                                        guide_top..=guide_bottom,
                                                        egui::Stroke::new(
                                                            1.0,
                                                            palette.border_hairline,
                                                        ),
                                                    );
                                                }
                                            }
                                            ui.add_space(theme.spacing.xs);
                                        }
                                        drop(groups);
                                        if clear_search_request {
                                            self.sidebar_filter.clear();
                                        }
                                        // While the search box has the keyboard, ↑/↓ walk
                                        // the visible sessions and Enter hands over to the
                                        // composer.
                                        if ui.memory(|memory| memory.focused()) == Some(search_id)
                                            && !visible_sessions.is_empty()
                                        {
                                            let current = visible_sessions.iter().position(|id| {
                                                Some(id.as_str()) == self.selected.as_deref()
                                            });
                                            let (down, up, enter) = sidebar_keys;
                                            let last = visible_sessions.len() - 1;
                                            let next = if down {
                                                Some(
                                                    current
                                                        .map_or(0, |index| (index + 1).min(last)),
                                                )
                                            } else if up {
                                                Some(
                                                    current
                                                        .map_or(0, |index| index.saturating_sub(1)),
                                                )
                                            } else {
                                                None
                                            };
                                            if let Some(next) = next {
                                                if current != Some(next) {
                                                    clicked_session =
                                                        Some(visible_sessions[next].clone());
                                                    self.sidebar_keyboard_nav = true;
                                                    // Walking the list keeps the keyboard in
                                                    // the search box; Enter hands it over.
                                                    self.sidebar_keep_focus = true;
                                                }
                                            }
                                            if enter {
                                                self.refocus_composer = true;
                                            }
                                        }
                                        if let Some(id) = toggle_project {
                                            if self.expanded_projects.contains(&id) {
                                                self.expanded_projects.remove(&id);
                                            } else {
                                                self.expanded_projects.insert(id);
                                            }
                                        }
                                        if let Some(id) = toggle_more {
                                            if self.expanded_sessions.contains(&id) {
                                                self.expanded_sessions.remove(&id);
                                            } else {
                                                self.expanded_sessions.insert(id);
                                            }
                                        }
                                        if let Some((id, name)) = rename_request {
                                            self.rename_target = Some(id);
                                            self.rename_name = name;
                                            self.rename_open = true;
                                        }
                                        if let Some((id, name)) = delete_project_request {
                                            self.delete_target =
                                                Some(DeleteTarget::Project { id, name });
                                            self.delete_open = true;
                                        }
                                        if let Some((id, title)) = session_rename_request {
                                            self.session_rename = Some((id, title));
                                        }
                                        if let Some(id) = archive_request {
                                            self.set_session_archived(id, true);
                                        }
                                        if let Some((id, title)) = delete_session_request {
                                            self.delete_target =
                                                Some(DeleteTarget::Session { id, title });
                                            self.delete_open = true;
                                        }
                                        if let Some(id) = clicked_session {
                                            self.select_session(id);
                                            self.open_module(Module::Sessions);
                                        }
                                    }
                                });
                            if let Some(project) = new_session_request.take() {
                                self.new_session(project);
                                self.open_module(Module::Sessions);
                            }
                            let footer_rect = ui.available_rect_before_wrap();
                            ui.painter().hline(
                                footer_rect.x_range(),
                                footer_rect.top(),
                                egui::Stroke::new(1.0, palette.border_hairline),
                            );
                            let mut module_request: Option<Module> = None;
                            ui.allocate_ui_with_layout(
                                footer_rect.size(),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let (avatar, _) = ui.allocate_exact_size(
                                        egui::Vec2::splat(22.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().rect_filled(
                                        avatar,
                                        egui::CornerRadius::same(6),
                                        palette.fill_muted,
                                    );
                                    let initial = ui.painter().layout_no_wrap(
                                        "N".to_owned(),
                                        theme.font_id(TextRole::Nav),
                                        palette.label_secondary,
                                    );
                                    ui.painter().galley(
                                        avatar.center() - initial.size() / 2.0,
                                        initial,
                                        palette.label_secondary,
                                    );
                                    Badge::new(format!("v{}", crate::updater::APP_VERSION))
                                        .bordered(false)
                                        .show(ui)
                                        .on_hover_text(format!(
                                            "{}: v{}",
                                            t!("当前版本"),
                                            crate::updater::APP_VERSION
                                        ));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        // Workbench is a first-class launcher beside the
                                        // module menu, not an item hidden inside it.
                                        MenuButton::new(t!("模块与设置"))
                                            .icon(Icon::Grid)
                                            .icon_only(true)
                                            .width(200.0)
                                            .show(ui, |ui| {
                                                for module in Module::ALL {
                                                    if module == Module::Sessions {
                                                        continue;
                                                    }
                                                    if menu_item(
                                                        ui,
                                                        module.label(),
                                                        Some(module.icon()),
                                                        None,
                                                        true,
                                                    )
                                                    .clicked()
                                                    {
                                                        module_request = Some(module);
                                                    }
                                                }
                                            });
                                        if IconButton::new(Module::Workbench.icon(), t!("工作台"))
                                            .selected(self.module == Module::Workbench)
                                            .tooltip_above()
                                            .show(ui)
                                            .clicked()
                                        {
                                            module_request = Some(Module::Workbench);
                                        }
                                    });
                                },
                            );
                            if let Some(module) = module_request {
                                self.open_module(module);
                            }
                        });
                });
            },
        );
        if rail_fits {
            self.rail_keep_open = false;
            self.rail_collapsed = !rail_expanded;
        } else if rail_expanded {
            self.rail_collapsed = false;
            self.rail_keep_open = true;
        }

        if self.module == Module::Sessions {
            self.load_session_extras();
            // Every tab stays draggable; exact_size would disable the splitter
            // (the Files panel used to freeze the centre/right ratio). The
            // centre keeps its reading width and the right panel takes the rest.
            let available_width = root.available_rect_before_wrap().width();
            let panel_maximized = self.right_maximized && self.inspector_open;
            let (_default_width, normal_min, normal_max) = right_panel_widths(available_width);
            // egui's Panel prefers its stored PanelState over default_size on
            // every frame after the first. Recompute the split from the desired
            // centre width so a narrow first frame, window restore, rail drag,
            // or zoom cannot freeze a squeezed centre. Skip the write while the
            // splitter is moving so the drag itself stays in control.
            // Panel::right below receives an already-persistent id as its salt,
            // so the stored PanelState lives under the doubly-scoped id.
            let normal_id =
                root.make_persistent_id(root.make_persistent_id(("native-right-panel", false)));
            let resize_id = normal_id.with("__resize");
            let splitter_busy = ctx
                .read_response(resize_id)
                .is_some_and(|response| response.dragged() || response.drag_stopped());
            let desired_centre = self
                .centre_width
                .filter(|width| width.is_finite() && *width >= CENTER_PANEL_MIN_W)
                .unwrap_or(CENTER_PANEL_TARGET_W);
            let fitted_width = right_panel_width_for_centre(available_width, desired_centre);
            if !panel_maximized && !splitter_busy {
                set_right_panel_width(&ctx, normal_id, fitted_width);
            }
            let (panel_width, panel_min, panel_max) = if panel_maximized {
                (available_width, available_width, available_width)
            } else {
                (fitted_width, normal_min, normal_max)
            };
            let mut panel_open = self.inspector_open && panel_fits;
            // All tabs share one PanelState so activation never changes width.
            // Maximizing uses its own id so the normal width survives the round trip.
            let right_panel = egui::Panel::right(
                root.make_persistent_id(("native-right-panel", panel_maximized)),
            )
            .show_separator_line(true)
            .drag_to_open(false)
            .resizable(!panel_maximized)
            .default_size(panel_width)
            .min_size(panel_min)
            .max_size(panel_max)
            .frame(
                WorkspacePane::new()
                    .column(true)
                    .fill(palette.bg_elevated)
                    .padding(0, 0)
                    .frame(&theme),
            );
            let mut collapse_panel = false;
            right_panel.show_collapsible(root, &mut panel_open, |ui| {
                let mut activate = None;
                let mut close = None;
                let mut add = None;
                let mut toggle_maximize = false;
                let spacing_y = ui.spacing().item_spacing.y;
                ui.spacing_mut().item_spacing.y = 0.0;
                let header = ui.allocate_ui_with_layout(
                    egui::Vec2::new(ui.available_width(), Self::titlebar_height()),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.add_space(8.0);
                        let open = self.right_tabs.clone();
                        // Scrolls only when the open tabs exceed the strip; + and
                        // maximize stay pinned right. A maximized panel also
                        // carries the window-edge controls, because the centre
                        // titlebar has no width left.
                        let caption_w = if cfg!(target_os = "windows") {
                            184.0
                        } else {
                            0.0
                        };
                        let maximized_chrome = if self.right_maximized { 72.0 } else { 0.0 };
                        let tabs_max =
                            (ui.available_width() - 112.0 - caption_w - maximized_chrome)
                                .max(120.0);
                        let centre_y = ui.max_rect().center().y;
                        // ScrollArea places its horizontal content four points below
                        // the supplied lane's centre; compensate at the viewport
                        // boundary instead of moving each tab or action button.
                        let mut tabs_ui = centred_lane(ui, centre_y - 4.0, tabs_max, 28.0);
                        ScrollArea::horizontal()
                            .id_salt("native-right-tabs")
                            .max_width(tabs_max)
                            .max_height(28.0)
                            .content_margin(egui::Margin::ZERO)
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                            )
                            .auto_shrink([true, true])
                            .show(&mut tabs_ui, |ui| {
                                ui.horizontal(|ui| {
                                    for tab in &open {
                                        let label = right_tab_label(*tab);
                                        let active = self.right_tab == *tab;
                                        let count = self.right_tab_count(*tab);
                                        let trailing = if count > 0 {
                                            Some(count.to_string())
                                        } else {
                                            None
                                        };
                                        let chip = tab_chip(
                                            ui,
                                            &theme,
                                            active,
                                            label,
                                            TabMark::Icon(right_tab_icon(*tab)),
                                            trailing,
                                            t!("关闭面板"),
                                            true,
                                            TabStyle::Panel,
                                        );
                                        if chip.clicked {
                                            activate = Some(*tab);
                                        }
                                        if chip.closed {
                                            close = Some(*tab);
                                        }
                                    }
                                });
                            });
                        let mut add_ui = centred_lane(ui, centre_y, 32.0, 32.0);
                        MenuButton::new(t!("打开面板"))
                            .icon(Icon::Plus)
                            .icon_only(true)
                            .width(196.0)
                            .show(&mut add_ui, |ui| {
                                for tab in [
                                    TAB_PLAN,
                                    TAB_FILES,
                                    TAB_MEMORY,
                                    TAB_TABLES,
                                    TAB_CHANGES,
                                    TAB_TERMINAL,
                                    TAB_BROWSER,
                                    TAB_TRAJECTORY,
                                    TAB_INSPECTOR,
                                ] {
                                    let label = right_tab_label(tab);
                                    let text = if self.right_tabs.contains(&tab) {
                                        format!("{label} ·")
                                    } else {
                                        label.to_owned()
                                    };
                                    if menu_item(
                                        ui,
                                        text.as_str(),
                                        Some(right_tab_icon(tab)),
                                        None,
                                        true,
                                    )
                                    .clicked()
                                    {
                                        add = Some(tab);
                                    }
                                }
                            });
                        let mut maximize_ui = centred_lane(ui, centre_y, 32.0, 32.0);
                        if IconButton::new(
                            if self.right_maximized {
                                Icon::FitWindow
                            } else {
                                Icon::ActualSize
                            },
                            if self.right_maximized {
                                t!("还原面板")
                            } else {
                                t!("最大化面板")
                            },
                        )
                        .size(ControlSize::Medium)
                        .selected(self.right_maximized)
                        .shortcut(Keybinding::key(egui::Key::M).command().shift())
                        .show(&mut maximize_ui)
                        .clicked()
                        {
                            toggle_maximize = true;
                        }
                        if self.right_maximized {
                            if IconButton::new(Icon::Command, t!("命令面板"))
                                .size(ControlSize::Medium)
                                .shortcut(Keybinding::key(egui::Key::K).command())
                                .show(ui)
                                .clicked()
                            {
                                self.palette.toggle();
                            }
                            if IconButton::new(Icon::PanelRight, t!("收起右面板"))
                                .size(ControlSize::Medium)
                                .shortcut(Keybinding::key(egui::Key::B).command().shift())
                                .show(ui)
                                .clicked()
                            {
                                collapse_panel = true;
                            }
                        }
                        if cfg!(target_os = "windows") {
                            if let Some(command) = Self::windows_caption_buttons(ui, &theme) {
                                ui.ctx().send_viewport_cmd(command);
                            }
                        } else {
                            ui.add_space(8.0);
                        }
                    },
                );
                chrome_hairline(ui, header.response.rect, palette.border_hairline);
                if let Some(tab) = activate {
                    self.open_right_tab(tab);
                }
                if let Some(tab) = close {
                    self.close_right_tab(tab);
                }
                if let Some(tab) = add {
                    self.open_right_tab(tab);
                }
                if toggle_maximize {
                    self.right_maximized = !self.right_maximized;
                }
                egui::Frame::new()
                    .inner_margin(Margin::symmetric(8, 8))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = spacing_y;
                        if !self.right_tabs.contains(&self.right_tab) {
                            EmptyState::new(Icon::PanelRight, t!("还没有打开的面板"))
                                .description(t!("点击 + 添加面板"))
                                .show(ui);
                            return;
                        }
                        let plan_doc = self.plan_doc_resolved();
                        if self.right_tab == TAB_PLAN {
                            plan_prefill = self.plan_panel(ui, &theme, plan_doc.as_ref());
                        } else if self.right_tab == TAB_FILES {
                            file_action = self.file_panel(ui, &theme);
                        } else if self.right_tab == TAB_MEMORY {
                            self.memory_panel(ui, &theme);
                        } else if self.right_tab == TAB_TABLES {
                            self.tables_panel(ui, &theme);
                        } else if self.right_tab == TAB_CHANGES {
                            changes_action = self.changes_panel(ui, &theme);
                        } else if self.right_tab == TAB_TERMINAL {
                            self.terminal_panel(ui, &theme);
                        } else if self.right_tab == TAB_TRAJECTORY {
                            self.trajectory_panel(ui, &theme);
                        } else if self.right_tab == TAB_BROWSER {
                            self.web_panel(ui);
                        } else {
                            pending_action = self.inspector_panel(ui, &theme);
                        }
                    });
            });
            if collapse_panel {
                panel_open = false;
                self.right_maximized = false;
            }
            if panel_fits {
                self.inspector_open = panel_open;
                self.panel_keep_open = false;
            } else if panel_open {
                self.inspector_open = true;
                self.panel_keep_open = true;
            }
            // Remember the centre width the user dragged to. Defaults stay
            // unrecorded so the next launch still opens on the 764pt target.
            // The release frame stores the final dragged split into PanelState.
            if self.inspector_open && !panel_maximized && splitter_busy {
                if let Some(state) = egui::PanelState::load(&ctx, normal_id) {
                    let width = state.outer_rect.width();
                    let centre = available_width - width;
                    if centre.is_finite() && centre >= CENTER_PANEL_MIN_W {
                        self.centre_width = Some(centre);
                    }
                }
            }
        }

        let panel_owns_trailing_edge = self.module == Module::Sessions
            && self.inspector_open
            && (panel_fits || self.panel_keep_open);
        egui::Panel::top("native-titlebar")
            .exact_size(Self::titlebar_height())
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(palette.bg_elevated))
            .show(root, |ui| {
                self.titlebar(ui, &theme, rail_expanded, !panel_owns_trailing_edge)
            });

        let mut computer_open = self.computer_window;
        let (desktop_w, desktop_h) = self
            .env_status
            .as_ref()
            .filter(|status| status.desktop_width > 0 && status.desktop_height > 0)
            .map(|status| (status.desktop_width as f32, status.desktop_height as f32))
            .unwrap_or((1280.0, 800.0));
        egui::Window::new(t!("桌面预览"))
            .id(root.make_persistent_id("native-computer-window"))
            .open(&mut computer_open)
            .order(egui::Order::Foreground)
            .default_size(fit_window_size(desktop_w, desktop_h, ctx.content_rect()))
            .default_pos([300.0, 70.0])
            .min_size([640.0, 480.0])
            .resizable(true)
            .show(&ctx, |ui| match &self.env_status {
                Some(status) if !status.novnc_url.is_empty() => {
                    let cover = self
                        .rail_material_active()
                        .then(|| self.effective_theme().palette.bg_elevated);
                    if let Some(panel) = &mut self.computer_web {
                        panel.show(ui);
                        if let (Some(fill), Some(rect)) = (cover, panel.placeholder_rect()) {
                            ui.painter()
                                .rect_filled(rect, egui::CornerRadius::ZERO, fill);
                        }
                    }
                }
                Some(status) => {
                    Notice::info(t!("桌面环境未就绪"))
                        .body(if status.degraded && !status.degraded_reason.is_empty() {
                            status.degraded_reason.as_str()
                        } else {
                            t!("需要 desktop profile 的沙箱容器；当前为 cli 或容器未运行。")
                        })
                        .show(ui);
                }
                None => {
                    EmptyState::new(Icon::Terminal, t!("等待桌面环境状态"))
                        .description(t!("连接后端后显示 noVNC 桌面画面。"))
                        .show(ui);
                }
            });
        self.computer_window = computer_open;
        let mut browser_open = self.browser_window;
        let mut browser_reconnect = false;
        egui::Window::new(t!("浏览器预览"))
            .id(root.make_persistent_id("native-browser-live-window"))
            .open(&mut browser_open)
            .order(egui::Order::Foreground)
            .default_size(fit_window_size(960.0, 640.0, ctx.content_rect()))
            .default_pos([360.0, 90.0])
            .min_size([420.0, 320.0])
            .resizable(true)
            .show(&ctx, |ui| {
                ui.horizontal(|ui| {
                    let state = self.browser_live.status.state.as_str();
                    Badge::new(match state {
                        "live" => t!("实时"),
                        "connecting" => t!("连接中"),
                        "closed" => t!("已关闭"),
                        _ => t!("错误"),
                    })
                    .tone(match state {
                        "live" => Tone::Success,
                        "connecting" => Tone::Accent,
                        "closed" => Tone::Neutral,
                        _ => Tone::Danger,
                    })
                    .bordered(false)
                    .show(ui);
                    Badge::new(t!("只读")).bordered(false).show(ui);
                    let page = if self.browser_live.status.title.is_empty() {
                        self.browser_live.status.url.clone()
                    } else {
                        self.browser_live.status.title.clone()
                    };
                    if !page.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(page)
                                    .font(theme.font_id(TextRole::Caption))
                                    .color(theme.palette.label_secondary),
                            )
                            .truncate(),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if crate::widgets::row_action(Icon::Refresh, t!("重连"))
                            .show(ui)
                            .clicked()
                        {
                            browser_reconnect = true;
                        }
                    });
                });
                ui.add_space(6.0);
                if let Some(error) = self.browser_live.status.error.clone() {
                    Notice::danger(t!("浏览器预览不可用"))
                        .body(error.as_str())
                        .show(ui);
                    ui.add_space(6.0);
                }
                if self.browser_live.status.state == "closed" {
                    Notice::info(t!("页面已关闭"))
                        .body(t!("显示关闭前的最后一帧。"))
                        .show(ui);
                    ui.add_space(6.0);
                }
                if let Some(bytes) = self.browser_live.frame.clone() {
                    if self.browser_frame_seq != self.browser_live.frame_seq {
                        self.browser_frame_seq = self.browser_live.frame_seq;
                        let view = self
                            .browser_frame
                            .get_or_insert_with(danmo_ui::image::FrameView::new);
                        let _ = view.update(ui.ctx(), &bytes);
                    }
                    if let Some(view) = &mut self.browser_frame {
                        if view.show(ui).is_none() {
                            EmptyState::new(Icon::Image, t!("等待 Agent 打开页面")).show(ui);
                        }
                    }
                } else {
                    EmptyState::new(Icon::Image, t!("等待 Agent 打开页面"))
                        .description(t!("Agent 打开浏览器页面后，这里显示实时画面。"))
                        .show(ui);
                }
            });
        self.browser_window = browser_open;
        if browser_reconnect {
            self.browser_live.disconnect();
        }
        if let Some(text) = plan_prefill {
            self.draft = text;
            self.toasts
                .success(&self.ctx, t!("计划已填入输入框，按 Enter 开始执行"));
        }
        if let Some(action) = file_action {
            self.handle_file_action(action);
        }
        if let Some(action) = changes_action {
            self.handle_changes_action(action);
        }
        let mut submitted = false;
        let mut queued = false;
        let mut stop_turn: Option<String> = None;
        let mut drill_request: Option<String> = None;
        let mut decisions: Vec<UiAction> = Vec::new();
        if self.module == Module::Sessions {
            let center_rect = root.available_rect_before_wrap();
            let composer_width = (center_rect.width() - 16.0)
                .clamp(160.0, 720.0)
                .min((center_rect.width() - 8.0).max(160.0));
            // Entrance slide when the dock hands the keyboard back to the composer.
            let slide = danmo_ui::widgets::motion::toggle(
                &ctx,
                root.make_persistent_id("native-composer-slide"),
                !self.had_pending,
                theme.motion.disclosure,
            );
            let composer_anchor = egui::pos2(
                center_rect.center().x - composer_width / 2.0,
                center_rect.bottom() - 12.0 + (1.0 - slide) * 12.0,
            );
            let composer_bounds = egui::Rect::from_min_max(
                egui::pos2(center_rect.left(), center_rect.top() + 56.0),
                center_rect.max,
            );
            let composer_area = egui::Area::new(egui::Id::unique("native-floating-composer"))
                .order(egui::Order::Foreground)
                .fixed_pos(composer_anchor)
                .pivot(egui::Align2::LEFT_BOTTOM)
                .constrain_to(composer_bounds)
                .fade_in(false)
                .show(&ctx, |ui| {
                    ui.set_width(composer_width);
                    ui.set_max_width(composer_width);

                    ui.add_space(8.0);
                    let finished_delegates: HashSet<String> = self
                        .events
                        .iter()
                        .filter(|event| event.kind == "delegate.completed")
                        .map(|event| payload_str(event, "callId"))
                        .filter(|call| !call.is_empty())
                        .collect();
                    let experts: Vec<(String, String, bool)> = self
                        .events
                        .iter()
                        .filter(|event| event.kind == "delegate.started")
                        .filter(|event| {
                            let call = payload_str(event, "callId");
                            !finished_delegates.contains(&call)
                        })
                        .filter_map(|event| {
                            let child = payload_str(event, "childTurnId");
                            if child.is_empty() {
                                return None;
                            }
                            let agent = payload_str(event, "agentId");
                            let waiting = self.events.iter().any(|other| {
                                other.turn_id.as_deref() == Some(child.as_str())
                                    && ((other.kind == "permission.ask"
                                        && !self.approval_closed(other))
                                        || (other.kind == "ask_user.pending"
                                            && !self.ask_closed(other)))
                            });
                            Some((agent, child, waiting))
                        })
                        .collect();
                    if !experts.is_empty() && !self.compose_open {
                        egui::Frame::new()
                            .fill(palette.bg_page)
                            .inner_margin(Margin::symmetric(0, 2))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.add_space(16.0);
                                    for (agent, child, waiting) in &experts {
                                        let label = if *waiting {
                                            crate::i18n::fill(
                                                t!("{agent} · 等待处理"),
                                                &[("agent", agent.to_owned())],
                                            )
                                        } else {
                                            crate::i18n::fill(
                                                t!("{agent} · 专家回合"),
                                                &[("agent", agent.to_owned())],
                                            )
                                        };
                                        if Button::new(label.as_str())
                                            .icon(Icon::ArrowRight)
                                            .size(ControlSize::Small)
                                            .variant(ButtonVariant::Ghost)
                                            .show(ui)
                                            .clicked()
                                        {
                                            drill_request = Some(child.clone());
                                        }
                                    }
                                });
                            });
                        ui.add_space(6.0);
                    }
                    let mut remove_attachment = None;
                    let attachments = self.attachments.clone();
                    if !attachments.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.add_space(16.0);
                            for (index, attachment) in attachments.iter().enumerate() {
                                egui::Frame::new()
                                    .fill(palette.surface_inset)
                                    .corner_radius(egui::CornerRadius::same(theme.radius.button))
                                    .inner_margin(Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            if let Some(texture) =
                                                self.attach_thumb(&ctx, attachment)
                                            {
                                                ui.add(
                                                    egui::Image::new(&texture)
                                                        .fit_to_exact_size(egui::Vec2::splat(28.0))
                                                        .corner_radius(egui::CornerRadius::same(4)),
                                                );
                                            }
                                            ui.label(
                                                RichText::new(crate::modules::truncate(
                                                    attachment.name.as_str(),
                                                    28,
                                                ))
                                                .font(
                                                    danmo_ui::theme(ui.ctx())
                                                        .font_id(TextRole::Caption),
                                                )
                                                .color(palette.label_secondary),
                                            );
                                            Badge::new(attachment.size_label())
                                                .bordered(false)
                                                .show(ui);
                                            if crate::widgets::row_action(
                                                Icon::Close,
                                                t!("移除附件"),
                                            )
                                            .show(ui)
                                            .clicked()
                                            {
                                                remove_attachment = Some(index);
                                            }
                                        });
                                    });
                            }
                        });
                    }
                    if let Some(index) = remove_attachment {
                        self.attachments.remove(index);
                    }
                    let running_turn = self
                        .activity
                        .get(&self.selected.clone().unwrap_or_default())
                        .and_then(|activity| activity.running_turn_id.clone())
                        .or_else(|| {
                            self.turns
                                .iter()
                                .rev()
                                .find(|turn| !turn.nested && turn.status == "running")
                                .map(|turn| turn.id.clone())
                        });
                    let turn_running = !self.compose_open && running_turn.is_some();
                    let pending: Vec<EventDto> = self
                        .events
                        .iter()
                        .filter(|event| {
                            (event.kind == "permission.ask" && !self.approval_closed(event))
                                || (event.kind == "ask_user.pending" && !self.ask_closed(event))
                        })
                        .cloned()
                        .collect();
                    // A draft session has no requests of its own: the previous
                    // session's dock must never stand in for the new composer.
                    let dock_open = !self.compose_open && !pending.is_empty();
                    if self.had_pending && !dock_open && !self.sidebar_keep_focus {
                        self.refocus_composer = true;
                    }
                    self.had_pending = dock_open;
                    let m = danmo_ui::widgets::motion::toggle(
                        ui.ctx(),
                        ui.make_persistent_id("native-morph"),
                        dock_open,
                        theme.motion.disclosure,
                    );
                    if m > 0.02 {
                        ui.set_opacity(m);
                        ui.add_space((1.0 - m) * 12.0);
                        // The reference shows the first two decisions and can
                        // expand the rest. A bounded scroller keeps the queue
                        // and Composer reachable on shorter windows.
                        ScrollArea::vertical()
                            .id_salt("native-request-decisions")
                            .max_height({
                                let cap = if self.show_all_requests { 560.0 } else { 420.0 };
                                (center_rect.height() * 0.36).clamp(160.0, cap)
                            })
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                let visible = if self.show_all_requests {
                                    pending.len()
                                } else if self.pending.is_empty() {
                                    2
                                } else {
                                    // With a queue present, keep the first decision,
                                    // queue and Composer all visible on shorter windows.
                                    1
                                };
                                for (index, event) in pending.iter().take(visible).enumerate() {
                                    if let Some(action) =
                                        self.request_dock(ui, event, (index + 1, pending.len()))
                                    {
                                        decisions.push(action);
                                    }
                                    ui.add_space(6.0);
                                }
                                if pending.len() > 2 {
                                    let label = if self.show_all_requests {
                                        t!("收起待处理项").to_owned()
                                    } else {
                                        t!("展开其余 {} 项").replace(
                                            "{}",
                                            &pending.len().saturating_sub(visible).to_string(),
                                        )
                                    };
                                    if Button::new(label.as_str())
                                        .variant(ButtonVariant::Ghost)
                                        .size(ControlSize::Small)
                                        .show(ui)
                                        .clicked()
                                    {
                                        self.show_all_requests = !self.show_all_requests;
                                    }
                                }
                            });
                        ui.add_space(6.0);
                    }
                    ui.set_opacity(1.0);
                    if !self.compose_open && !self.pending.is_empty() {
                        if let Some(action) = pending_queue(
                            ui,
                            &self.pending,
                            &self.pending_busy,
                            &mut self.pending_edit,
                            turn_running,
                        ) {
                            pending_action = Some(action);
                        }
                        ui.add_space(8.0);
                    }
                    let skill_tokens: Vec<String> = self.summon_skills.clone();
                    let experts: Vec<(String, String)> = self
                        .agents
                        .iter()
                        .filter(|agent| self.summon_experts.contains(&agent.id))
                        .map(|agent| {
                            (
                                agent.id.clone(),
                                if agent.name.is_empty() {
                                    agent.id.clone()
                                } else {
                                    agent.name.clone()
                                },
                            )
                        })
                        .collect();
                    if let Some(primary) = self
                        .agents
                        .iter()
                        .find(|agent| agent.mode != "subagent")
                        .map(|agent| agent.id.clone())
                    {
                        if self.send_agent.is_empty() {
                            self.send_agent = primary.clone();
                        }
                        if self.compose_agent.is_empty() {
                            self.compose_agent = primary;
                        }
                    }
                    let lead_id = if self.compose_open {
                        self.compose_agent.clone()
                    } else {
                        self.send_agent.clone()
                    };
                    let can_delegate = self
                        .agents
                        .iter()
                        .find(|agent| agent.id == lead_id.as_str())
                        .is_some_and(|agent| agent.can_delegate);
                    let slash_query = if turn_running || dock_open {
                        None
                    } else {
                        self.draft
                            .strip_prefix('/')
                            .filter(|rest| !rest.contains(char::is_whitespace))
                            .map(|rest| rest.to_lowercase())
                    };
                    let root_mention = if turn_running || dock_open {
                        None
                    } else {
                        workspace_root_mention_query(&self.draft)
                    };
                    let root_query = root_mention
                        .as_ref()
                        .map(|(_, query)| query.as_str())
                        .unwrap_or_default();
                    let root_mentions = self.workspace_root_mentions();
                    let root_matches: Vec<_> = root_mentions
                        .iter()
                        .filter(|root| {
                            root_query.is_empty()
                                || root.token.to_lowercase().contains(root_query)
                                || root.path.to_lowercase().contains(root_query)
                                || root.description.to_lowercase().contains(root_query)
                        })
                        .collect();
                    let root_picker_open = root_mention.as_ref().is_some_and(|(_, query)| {
                        self.root_mention_dismissed.as_deref() != Some(query.as_str())
                    }) && !root_matches.is_empty();
                    if slash_query.is_some() || root_mention.is_some() {
                        self.show_skills = false;
                        self.show_experts = false;
                    } else {
                        self.slash_dismissed = None;
                    }
                    if root_mention.is_none() {
                        self.root_mention_dismissed = None;
                    }
                    // Escape puts either typed picker away until its query changes.
                    if let Some(query) = &slash_query {
                        if self.slash_dismissed.as_deref() != Some(query.as_str())
                            && ui.input_mut(|input| {
                                input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                            })
                        {
                            self.slash_dismissed = Some(query.clone());
                        }
                    }
                    if let Some((_, query)) = &root_mention {
                        if self.root_mention_dismissed.as_deref() != Some(query.as_str())
                            && ui.input_mut(|input| {
                                input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                            })
                        {
                            self.root_mention_dismissed = Some(query.clone());
                        }
                    }
                    let root_state_id = ui.make_persistent_id("native-root-mention-picker");
                    let mut root_selected: (String, usize) = ui
                        .data(|data| data.get_temp(root_state_id))
                        .unwrap_or_default();
                    if root_selected.0 != root_query {
                        root_selected = (root_query.to_owned(), 0);
                    }
                    let mut root_pick = None;
                    if root_picker_open {
                        let count = root_matches.len();
                        // Consume navigation before Composer so Enter selects a root
                        // instead of sending or inserting a newline.
                        if ui.input_mut(|input| {
                            input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                        }) {
                            root_selected.1 = (root_selected.1 + 1) % count;
                        }
                        if ui.input_mut(|input| {
                            input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                        }) {
                            root_selected.1 = (root_selected.1 + count - 1) % count;
                        }
                        let confirm = ui.input_mut(|input| {
                            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                                || input.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                        });
                        ui.data_mut(|data| data.insert_temp(root_state_id, root_selected.clone()));
                        if confirm {
                            root_pick =
                                Some(root_matches[root_selected.1.min(count - 1)].token.clone());
                        }
                    }
                    // Decisions and the pending queue sit above a live Composer:
                    // drafts queue while a turn or approval is active.
                    ui.add_space(6.0);
                    ui.horizontal_top(|ui| {
                        ui.add_space(16.0);
                        ui.vertical(|ui| {
                            ui.set_max_width((ui.available_width() - 16.0).min(720.0));
                            let has_skill_chips = !skill_tokens.is_empty();
                            let has_expert_chips = !experts.is_empty();
                            let has_attachments = !self.attachments.is_empty();
                            let pending_count = if dock_open { pending.len() } else { 0 };
                            let mut remove_skill: Option<String> = None;
                            let mut remove_expert: Option<String> = None;
                            let query = slash_query.clone().unwrap_or_default();
                            let mut pick: Option<String> = None;
                            let skills = if slash_query.is_some() {
                                self.ensure_composer_skills();
                                self.skills.value().cloned().unwrap_or_default()
                            } else {
                                Vec::new()
                            };
                            let matches: Vec<_> = if slash_query.is_some() {
                                skills
                                    .iter()
                                    .filter(|skill| {
                                        query.is_empty()
                                            || skill.id.to_lowercase().contains(&query)
                                            || skill.name.to_lowercase().contains(&query)
                                    })
                                    .take(6)
                                    .collect()
                            } else {
                                Vec::new()
                            };
                            let state_id = ui.make_persistent_id("native-slash-picker");
                            let mut selected: (String, usize) =
                                ui.data(|data| data.get_temp(state_id)).unwrap_or_default();
                            if selected.0 != query {
                                selected = (query.clone(), 0);
                            }
                            let count = matches.len();
                            if !matches.is_empty() {
                                // ↑/↓ move, Enter or Tab inserts. The keys are taken
                                // before the composer is drawn, so they never reach
                                // the text field.
                                if ui.input_mut(|input| {
                                    input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                                }) {
                                    selected.1 = (selected.1 + 1) % count;
                                }
                                if ui.input_mut(|input| {
                                    input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                                }) {
                                    selected.1 = (selected.1 + count - 1) % count;
                                }
                                let confirm = ui.input_mut(|input| {
                                    input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                                        || input.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                                });
                                ui.data_mut(|data| data.insert_temp(state_id, selected.clone()));
                                pick = if confirm {
                                    Some(matches[selected.1.min(count - 1)].id.clone())
                                } else {
                                    None
                                };
                            }
                            let efforts = self.composer_efforts();
                            if !efforts.iter().any(|effort| effort == &self.effort) {
                                self.effort = efforts[0].clone();
                            }
                            let model_efforts: Vec<(String, Vec<String>)> = self
                                .models
                                .iter()
                                .map(|model| (model.id.clone(), model.available_efforts.clone()))
                                .collect();
                            let mut effort_changed = false;
                            let mut model_changed = false;
                            let mut open_plan = false;
                            let mut open_browser_window = false;
                            let mut open_computer_window = false;
                            let browser_active = self.browser_activity()
                                || (self.browser_window
                                    && self.browser_live.status.state == "live");
                            let mut skill_anchor: Option<egui::Rect> = None;
                            let mut expert_anchor: Option<egui::Rect> = None;
                            let composer_anchor = ui.cursor().min;
                            let plan_doc = self.plan_doc_resolved();
                            // Status strip above the composer card: compact
                            // content-hugging chips, never a full-width banner.
                            if self.composer_details_open
                                && !self.compose_open
                                && (turn_running || browser_active || pending_count > 0)
                            {
                                // Keep the strip inside the composer width: a plain
                                // horizontal row expands the whole Area and the
                                // card beyond composer_width. Scroll horizontally
                                // with a hidden bar when chips exceed the width.
                                egui::ScrollArea::horizontal()
                                    .id_salt("native-composer-status-strip")
                                    .max_width(composer_width)
                                    .auto_shrink([false, true])
                                    .scroll_bar_visibility(
                                        egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                    )
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 8.0;
                                            if turn_running || pending_count > 0 {
                                                let meta = if pending_count > 0 {
                                                    format!("{} {}", pending_count, t!("项待处理"))
                                                } else {
                                                    String::new()
                                                };
                                                StatusChip::new(t!("Agent 运行中"))
                                                    .pulse(turn_running)
                                                    .tone(if turn_running {
                                                        Tone::Accent
                                                    } else {
                                                        Tone::Warning
                                                    })
                                                    .meta(&meta)
                                                    .show(ui);
                                            }
                                            if browser_active {
                                                let page =
                                                    if self.browser_live.status.title.is_empty() {
                                                        self.browser_live.status.url.clone()
                                                    } else {
                                                        self.browser_live.status.title.clone()
                                                    };
                                                if StatusChip::new(t!("浏览器活动中"))
                                                    .tone(Tone::Neutral)
                                                    .pulse(true)
                                                    .meta(&page)
                                                    .actionable(true)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    open_browser_window = true;
                                                }
                                            }
                                            if computer_active || self.computer_window {
                                                let geometry = self
                                                    .env_status
                                                    .as_ref()
                                                    .filter(|status| status.desktop_width > 0)
                                                    .map(|status| {
                                                        format!(
                                                            "{}×{}",
                                                            status.desktop_width,
                                                            status.desktop_height
                                                        )
                                                    })
                                                    .unwrap_or_default();
                                                if StatusChip::new(t!("Computer 活动中"))
                                                    .tone(Tone::Neutral)
                                                    .pulse(true)
                                                    .meta(&geometry)
                                                    .actionable(true)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    open_computer_window = true;
                                                }
                                            }
                                            if turn_running {
                                                if let Some(doc) = &plan_doc {
                                                    let unfinished = doc
                                                        .todos
                                                        .iter()
                                                        .filter(|todo| {
                                                            !crate::plan::is_finished(&todo.status)
                                                        })
                                                        .count();
                                                    if unfinished > 0 {
                                                        let current =
                                                            crate::plan::current_todo(&doc.todos)
                                                                .expect("unfinished");
                                                        let done = doc.todos.len() - unfinished;
                                                        let meta = format!(
                                                            "{done}/{} · {}",
                                                            doc.todos.len(),
                                                            current.content
                                                        );
                                                        if StatusChip::new(t!("当前步骤"))
                                                            .tone(Tone::Neutral)
                                                            .meta(&meta)
                                                            .actionable(true)
                                                            .show(ui)
                                                            .clicked()
                                                        {
                                                            open_plan = true;
                                                        }
                                                    }
                                                }
                                            }
                                        });
                                    });
                                ui.add_space(8.0);
                            }
                            let context_usage = if self.compose_open {
                                let compose_model = self.compose_model.clone();
                                let window = self.model_context_window(&compose_model);
                                (0, window, 0)
                            } else {
                                let summary = self.session_usage_summary();
                                let prompt = self.latest_prompt_tokens(&summary);
                                let model_id = self
                                    .current()
                                    .and_then(|session| session.model_id.clone())
                                    .unwrap_or_default();
                                let window = self.model_context_window(&model_id);
                                let pct = if window > 0 {
                                    ((prompt as f64 / window as f64) * 100.0).round() as i64
                                } else {
                                    0
                                };
                                (prompt, window, pct)
                            };
                            let (context_prompt, context_window, context_pct) = context_usage;
                            let context_tone = if context_pct >= 90 {
                                palette.danger
                            } else if context_pct >= 75 {
                                palette.warning
                            } else {
                                palette.label_tertiary
                            };
                            let context_text = format!(
                                "{} {} / {} · {}%",
                                t!("上下文"),
                                crate::modules::format_compact(context_prompt),
                                crate::modules::format_compact(context_window),
                                context_pct
                            );
                            let context_hover = format!(
                                "{}: {} / {} · {}%",
                                t!("上下文占用"),
                                crate::modules::format_compact(context_prompt),
                                crate::modules::format_compact(context_window),
                                context_pct
                            );
                            let show_composer_footer = self.composer_details_open;
                            let mut toggle_composer_details = false;
                            let mut composer =
                                Composer::new("native-composer-input", &mut self.draft)
                                    .floating(false)
                                    .autofocus(self.refocus_composer)
                                    .running(turn_running)
                                    .queue_mode(turn_running || dock_open)
                                    .has_draft(has_expert_chips || has_attachments)
                                    .placeholder(if self.compose_open {
                                        t!("输入会话目标，或键入 / 打开命令…")
                                    } else if dock_open {
                                        t!("先处理审批，或输入消息加入队列…")
                                    } else if turn_running {
                                        t!("Agent 运行中，可继续输入并加入队列…")
                                    } else {
                                        t!("继续输入，或键入 / 打开命令…")
                                    })
                                    .rows(2)
                                    .enabled(
                                        !self.sending
                                            && (self.selected.is_some() || self.compose_open),
                                    )
                                    .top(|ui| {
                                        if has_skill_chips || has_expert_chips {
                                            egui::Frame::new()
                                                .inner_margin(Margin::symmetric(14, 4))
                                                .show(ui, |ui| {
                                                    ui.horizontal_wrapped(|ui| {
                                                        for token in &skill_tokens {
                                                            egui::Frame::new()
                                                                .fill(palette.accent_surface)
                                                                .corner_radius(
                                                                    egui::CornerRadius::same(4),
                                                                )
                                                                .inner_margin(Margin::symmetric(
                                                                    8, 3,
                                                                ))
                                                                .show(ui, |ui| {
                                                                    ui.horizontal(|ui| {
                                                                let (slot, _) = ui
                                                                    .allocate_exact_size(
                                                                        egui::Vec2::splat(14.0),
                                                                        egui::Sense::hover(),
                                                                    );
                                                                Icon::Star.paint(
                                                                    ui.painter(),
                                                                    egui::Rect::from_center_size(
                                                                        slot.center(),
                                                                        egui::Vec2::splat(12.0),
                                                                    ),
                                                                    palette.accent,
                                                                );
                                                                ui.add_space(6.0);
                                                                ui.label(
                                                                    RichText::new(format!(
                                                                        "/{token}"
                                                                    ))
                                                                    .font(
                                                                        danmo_ui::theme(ui.ctx())
                                                                            .font_id(
                                                                                TextRole::Caption,
                                                                            ),
                                                                    )
                                                                    .color(palette.accent),
                                                                );
                                                                if crate::widgets::row_action(
                                                                    Icon::Close,
                                                                    t!("移除技能"),
                                                                )
                                                                .show(ui)
                                                                .clicked()
                                                                {
                                                                    remove_skill =
                                                                        Some(token.clone());
                                                                }
                                                            });
                                                                });
                                                        }
                                                        for (id, name) in &experts {
                                                            egui::Frame::new()
                                                                .fill(palette.accent_surface)
                                                                .corner_radius(
                                                                    egui::CornerRadius::same(4),
                                                                )
                                                                .inner_margin(Margin::symmetric(
                                                                    8, 3,
                                                                ))
                                                                .show(ui, |ui| {
                                                                    ui.horizontal(|ui| {
                                                                let (slot, _) = ui
                                                                    .allocate_exact_size(
                                                                        egui::Vec2::splat(14.0),
                                                                        egui::Sense::hover(),
                                                                    );
                                                                Icon::Users.paint(
                                                                    ui.painter(),
                                                                    egui::Rect::from_center_size(
                                                                        slot.center(),
                                                                        egui::Vec2::splat(12.0),
                                                                    ),
                                                                    palette.accent,
                                                                );
                                                                ui.add_space(6.0);
                                                                ui.label(
                                                                    RichText::new(name)
                                                                        .font(
                                                                            danmo_ui::theme(
                                                                                ui.ctx(),
                                                                            )
                                                                            .font_id(
                                                                                TextRole::Caption,
                                                                            ),
                                                                        )
                                                                        .color(palette.accent),
                                                                );
                                                                if crate::widgets::row_action(
                                                                    Icon::Close,
                                                                    &format!(
                                                                        "{} {name}",
                                                                        t!("移除专家")
                                                                    ),
                                                                )
                                                                .show(ui)
                                                                .clicked()
                                                                {
                                                                    remove_expert =
                                                                        Some(id.clone());
                                                                }
                                                            });
                                                                });
                                                        }
                                                    });
                                                });
                                        }
                                    })
                                    .toolbar_left(|ui| {
                                        if IconButton::new(Icon::Plus, t!("添加附件"))
                                            .size(ControlSize::Large)
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.attach_open = true;
                                            self.attach_error = None;
                                        }
                                        let skill_button =
                                            IconButton::new(Icon::Command, t!("选择技能"))
                                                .size(ControlSize::Large)
                                                .selected(self.show_skills || has_skill_chips)
                                                .enabled(!turn_running && !dock_open)
                                                .show(ui);
                                        skill_anchor = Some(skill_button.rect);
                                        if skill_button.clicked() {
                                            self.show_skills = !self.show_skills;
                                            self.show_experts = false;
                                            self.skill_query.clear();
                                        }
                                        let expert_button =
                                            IconButton::new(Icon::Users, t!("选择专家"))
                                                .size(ControlSize::Large)
                                                .selected(self.show_experts || has_expert_chips)
                                                .enabled(
                                                    can_delegate && !turn_running && !dock_open,
                                                )
                                                .show(ui);
                                        expert_anchor = Some(expert_button.rect);
                                        if expert_button.clicked() {
                                            self.show_experts = !self.show_experts;
                                            self.show_skills = false;
                                            self.expert_query.clear();
                                        }
                                    })
                                    .toolbar_right(|ui| {
                                        let effort_options: Vec<(String, &str)> = efforts
                                            .iter()
                                            .map(|effort| {
                                                (effort.clone(), effort_label(effort.as_str()))
                                            })
                                            .collect();
                                        if Select::new(
                                            "native-effort",
                                            &mut self.effort,
                                            &effort_options,
                                        )
                                        .width(78.0)
                                        .ghost(true)
                                        .show(ui)
                                        .changed()
                                        {
                                            effort_changed = true;
                                        }
                                        let model_labels: Vec<(String, String)> = self
                                            .models
                                            .iter()
                                            .map(|model| {
                                                (model.id.clone(), model_picker_label(model))
                                            })
                                            .collect();
                                        if !model_labels.is_empty() {
                                            let mut selected_model = if self.compose_open {
                                                self.compose_model.clone()
                                            } else {
                                                self.send_model.clone()
                                            };
                                            if selected_model.is_empty() {
                                                selected_model = model_labels[0].0.clone();
                                                if self.compose_open {
                                                    self.compose_model = selected_model.clone();
                                                } else {
                                                    self.send_model = selected_model.clone();
                                                }
                                            }
                                            let selected_model_label = self
                                                .models
                                                .iter()
                                                .find(|model| model.id == selected_model)
                                                .map(model_display_label)
                                                .unwrap_or_else(|| selected_model.clone());
                                            let options: Vec<(String, &str)> = model_labels
                                                .iter()
                                                .map(|(id, label)| (id.clone(), label.as_str()))
                                                .collect();
                                            if Select::new(
                                                "native-send-model",
                                                &mut selected_model,
                                                &options,
                                            )
                                            .trigger_label(&selected_model_label)
                                            .width(176.0)
                                            .ghost(true)
                                            .show(ui)
                                            .changed()
                                            {
                                                if self.compose_open {
                                                    self.compose_model = selected_model.clone();
                                                } else {
                                                    self.send_model = selected_model.clone();
                                                }
                                                if let Some((_, allowed)) = model_efforts
                                                    .iter()
                                                    .find(|(id, _)| id == &selected_model)
                                                {
                                                    if !allowed.iter().any(|e| e == &self.effort) {
                                                        self.effort = allowed[0].clone();
                                                    }
                                                }
                                                model_changed = true;
                                            }
                                        }
                                        if crate::widgets::row_action(Icon::Sliders, t!("详情"))
                                            .selected(self.composer_details_open)
                                            .show(ui)
                                            .clicked()
                                        {
                                            toggle_composer_details = true;
                                        }
                                    });
                            if show_composer_footer {
                                composer = composer.footer(|ui| {
                                    ui.horizontal(|ui| {
                                        if self.compose_open && !self.projects.is_empty() {
                                            let projects: Vec<(String, &str)> = self
                                                .projects
                                                .iter()
                                                .map(|project| {
                                                    (project.id.clone(), project.name.as_str())
                                                })
                                                .collect();
                                            let mut project = self
                                                .compose_project
                                                .clone()
                                                .unwrap_or_else(|| projects[0].0.clone());
                                            if Select::new(
                                                "native-compose-project",
                                                &mut project,
                                                &projects,
                                            )
                                            .width(126.0)
                                            .ghost(true)
                                            .show(ui)
                                            .changed()
                                            {
                                                self.compose_project = Some(project);
                                            }
                                        }
                                        let primaries: Vec<(String, String)> = self
                                            .agents
                                            .iter()
                                            .filter(|agent| agent.mode != "subagent")
                                            .map(|agent| {
                                                (
                                                    agent.id.clone(),
                                                    if agent.name.is_empty() {
                                                        agent.id.clone()
                                                    } else {
                                                        agent.name.clone()
                                                    },
                                                )
                                            })
                                            .collect();
                                        if !primaries.is_empty() {
                                            let mut agent = if self.compose_open {
                                                self.compose_agent.clone()
                                            } else {
                                                self.send_agent.clone()
                                            };
                                            if agent.is_empty() {
                                                agent = primaries[0].0.clone();
                                                if self.compose_open {
                                                    self.compose_agent = agent.clone();
                                                } else {
                                                    self.send_agent = agent.clone();
                                                }
                                            }
                                            let mut agent_index = primaries
                                                .iter()
                                                .position(|(id, _)| id == &agent)
                                                .unwrap_or(0);
                                            let changed = if primaries.len() == 1 {
                                                // One primary agent: nothing to choose, so a
                                                // quiet label instead of a boxed control inside
                                                // the footer frame (nested double outline).
                                                ui.label(
                                                    RichText::new(primaries[0].1.as_str())
                                                        .font(theme.font_id(TextRole::Nav))
                                                        .color(palette.label_secondary),
                                                );
                                                false
                                            } else if primaries.len() <= 4 {
                                                let options: Vec<(usize, &str)> = primaries
                                                    .iter()
                                                    .enumerate()
                                                    .map(|(index, (_, name))| {
                                                        (index, name.as_str())
                                                    })
                                                    .collect();
                                                Segmented::new(
                                                    "native-send-agent",
                                                    &mut agent_index,
                                                    &options,
                                                )
                                                .show(ui)
                                                .changed()
                                            } else {
                                                let options: Vec<(String, &str)> = primaries
                                                    .iter()
                                                    .map(|(id, name)| (id.clone(), name.as_str()))
                                                    .collect();
                                                Select::new(
                                                    "native-send-agent",
                                                    &mut agent,
                                                    &options,
                                                )
                                                .width(120.0)
                                                .ghost(true)
                                                .show(ui)
                                                .changed()
                                            };
                                            if changed {
                                                if primaries.len() <= 4 {
                                                    agent = primaries[agent_index].0.clone();
                                                }
                                                if self.compose_open {
                                                    self.compose_agent = agent.clone();
                                                } else {
                                                    self.send_agent = agent.clone();
                                                    if let Some(id) = self.selected.clone() {
                                                        if self.network {
                                                            let api = self.api.clone();
                                                            let ctx = self.ctx.clone();
                                                            std::thread::spawn(move || {
                                                                let _ = api.patch_session(
                                                                    &id,
                                                                    serde_json::json!({
                                                                        "agentId": agent
                                                                    }),
                                                                );
                                                                ctx.request_repaint();
                                                            });
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        let mut plan = self.plan_mode;
                                        if Switch::new(&mut plan, t!("计划")).show(ui).changed() {
                                            self.plan_mode = plan;
                                            if let Some(id) = self.selected.clone() {
                                                if self.network {
                                                    let api = self.api.clone();
                                                    let ctx = self.ctx.clone();
                                                    std::thread::spawn(move || {
                                                        let _ = api.patch_session(
                                                            &id,
                                                            serde_json::json!({
                                                                "planMode": plan
                                                            }),
                                                        );
                                                        ctx.request_repaint();
                                                    });
                                                }
                                            }
                                        }
                                        let branch = self
                                            .git_branches
                                            .value()
                                            .map(|branches| branches.current.clone())
                                            .filter(|branch| !branch.is_empty())
                                            .or_else(|| {
                                                self.changes
                                                    .as_ref()
                                                    .map(|changes| changes.branch.clone())
                                            })
                                            .unwrap_or_default();
                                        let show_context =
                                            composer_width >= 420.0 && context_prompt > 0;
                                        let context_width = if show_context {
                                            ui.painter()
                                                .layout_no_wrap(
                                                    context_text.clone(),
                                                    theme.font_id(TextRole::Caption),
                                                    context_tone,
                                                )
                                                .size()
                                                .x
                                        } else {
                                            0.0
                                        };
                                        if composer_width >= 420.0 && !branch.is_empty() {
                                            let branch_font = danmo_ui::theme(ui.ctx())
                                                .font_id(TextRole::Caption);
                                            let reserved = if show_context {
                                                context_width + 12.0
                                            } else {
                                                0.0
                                            };
                                            let max_label =
                                                (ui.available_width() - reserved - 20.0).max(0.0);
                                            let branch_label = if max_label >= 12.0 {
                                                clamp_text_width(
                                                    ui,
                                                    branch.as_str(),
                                                    &branch_font,
                                                    max_label,
                                                )
                                            } else {
                                                String::new()
                                            };
                                            if !branch_label.is_empty() {
                                                let (slot, _) = ui.allocate_exact_size(
                                                    egui::Vec2::splat(16.0),
                                                    egui::Sense::hover(),
                                                );
                                                Icon::GitBranch.paint(
                                                    ui.painter(),
                                                    egui::Rect::from_center_size(
                                                        slot.center(),
                                                        egui::Vec2::splat(12.0),
                                                    ),
                                                    palette.label_tertiary,
                                                );
                                                ui.add_space(4.0);
                                                ui.label(
                                                    RichText::new(branch_label)
                                                        .font(branch_font)
                                                        .color(palette.label_tertiary),
                                                )
                                                .on_hover_text(branch.as_str());
                                            }
                                        }
                                        if show_context {
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(context_text.as_str())
                                                            .font(theme.font_id(TextRole::Caption))
                                                            .color(context_tone),
                                                    )
                                                    .on_hover_text(context_hover.as_str());
                                                },
                                            );
                                        }
                                    });
                                });
                            }
                            if !self.compose_open {
                                composer = composer.queue_label(t!("排队"));
                            }
                            let result = composer.show(ui);
                            if toggle_composer_details {
                                self.composer_details_open = !self.composer_details_open;
                            }
                            self.composer_card_rect = result.response.rect;
                            if effort_changed || model_changed {
                                self.persist_session_model();
                            }
                            if open_plan {
                                self.open_right_tab(TAB_PLAN);
                            }
                            if open_browser_window {
                                self.browser_window = true;
                            }
                            if open_computer_window {
                                self.computer_window = true;
                            }
                            // Pickers float above the Composer like the reference popovers;
                            // they must never push the timeline content around.
                            // Anchor to the measured composer card rect so the
                            // popovers align in every layout, theme and width.
                            let card = if self.composer_card_rect.is_positive() {
                                self.composer_card_rect
                            } else {
                                egui::Rect::from_min_size(
                                    egui::pos2(composer_anchor.x + 16.0, composer_anchor.y),
                                    egui::vec2((composer_width - 32.0).max(240.0), 0.0),
                                )
                            };
                            let picker_pos = egui::pos2(card.left(), card.top() - 8.0);
                            let click_pos = ui.input(|i| {
                                i.pointer
                                    .any_click()
                                    .then(|| i.pointer.interact_pos())
                                    .flatten()
                            });
                            if self.show_skills && !turn_running && !dock_open {
                                self.ensure_composer_skills();
                                let skills = self.skills.value().cloned().unwrap_or_default();
                                let mut result = crate::widgets::PickerResult::default();
                                let response =
                                    egui::Area::new(ui.make_persistent_id("native-skill-popover"))
                                        .order(egui::Order::Foreground)
                                        .fixed_pos(picker_pos)
                                        .pivot(egui::Align2::LEFT_BOTTOM)
                                        .constrain_to(ui.ctx().content_rect())
                                        .show(ui.ctx(), |ui| {
                                            ui.set_width(card.width());
                                            ui.set_max_width(card.width());
                                            result = skill_picker(
                                                ui,
                                                &skills,
                                                &skill_tokens,
                                                &mut self.skill_query,
                                            );
                                        })
                                        .response;
                                if let Some(id) = result.picked {
                                    toggle_skill_token(&mut self.summon_skills, &id);
                                }
                                if result.closed {
                                    self.show_skills = false;
                                }
                                if let Some(pos) = click_pos {
                                    if !response.rect.contains(pos)
                                        && !skill_anchor.is_some_and(|rect| rect.contains(pos))
                                    {
                                        self.show_skills = false;
                                    }
                                }
                                if ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                                }) {
                                    self.show_skills = false;
                                }
                            }
                            if self.show_experts && can_delegate && !turn_running && !dock_open {
                                let experts = self.agents.clone();
                                let mut result = crate::widgets::PickerResult::default();
                                let response =
                                    egui::Area::new(ui.make_persistent_id("native-expert-popover"))
                                        .order(egui::Order::Foreground)
                                        .fixed_pos(picker_pos)
                                        .pivot(egui::Align2::LEFT_BOTTOM)
                                        .constrain_to(ui.ctx().content_rect())
                                        .show(ui.ctx(), |ui| {
                                            ui.set_width(card.width());
                                            ui.set_max_width(card.width());
                                            result = expert_picker(
                                                ui,
                                                &experts,
                                                &self.summon_experts,
                                                lead_id.as_str(),
                                                &mut self.expert_query,
                                            );
                                        })
                                        .response;
                                if let Some(id) = result.picked {
                                    if !self.summon_experts.remove(&id) {
                                        self.summon_experts.insert(id);
                                    }
                                }
                                if result.closed {
                                    self.show_experts = false;
                                }
                                if let Some(pos) = click_pos {
                                    if !response.rect.contains(pos)
                                        && !expert_anchor.is_some_and(|rect| rect.contains(pos))
                                    {
                                        self.show_experts = false;
                                    }
                                }
                                if ui.input_mut(|i| {
                                    i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                                }) {
                                    self.show_experts = false;
                                }
                            }
                            if let Some((start, query)) = root_mention.clone() {
                                if root_picker_open
                                    && self.root_mention_dismissed.as_deref()
                                        != Some(query.as_str())
                                {
                                    let response = egui::Area::new(
                                        ui.make_persistent_id("native-root-mention-popover"),
                                    )
                                    .order(egui::Order::Foreground)
                                    .fixed_pos(picker_pos)
                                    .pivot(egui::Align2::LEFT_BOTTOM)
                                    .constrain_to(ui.ctx().content_rect())
                                    .show(ui.ctx(), |ui| {
                                        ui.set_width(card.width());
                                        ui.set_max_width(card.width());
                                        WorkspacePane::new()
                                            .floating(true)
                                            .fill(theme.palette.bg_popover)
                                            .padding(12, 10)
                                            .margin(0, 0)
                                            .frame(&theme)
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width().min(720.0));
                                                ui.set_min_height(300.0);
                                                ui.label(
                                                    RichText::new(t!("工作区目录"))
                                                        .font(theme.font_id(TextRole::Nav))
                                                        .strong()
                                                        .color(palette.label_primary),
                                                );
                                                ui.add_space(6.0);
                                                ScrollArea::vertical()
                                                    .id_salt("native-composer-root-options")
                                                    .max_height(198.0)
                                                    .auto_shrink([false, false])
                                                    .show(ui, |ui| {
                                                        for (index, root) in
                                                            root_matches.iter().enumerate()
                                                        {
                                                            let access =
                                                                if root.access == "read_write" {
                                                                    t!("可读写")
                                                                } else {
                                                                    t!("只读")
                                                                };
                                                            let detail = if root
                                                                .description
                                                                .trim()
                                                                .is_empty()
                                                            {
                                                                root.path.clone()
                                                            } else {
                                                                format!(
                                                                    "{} · {}",
                                                                    root.path, root.description
                                                                )
                                                            };
                                                            let response =
                                                                ListRow::new(root.token.as_str())
                                                                    .badge(access, Tone::Neutral)
                                                                    .subtitle(&detail)
                                                                    .selected(
                                                                        index == root_selected.1,
                                                                    )
                                                                    .neutral_selected(true)
                                                                    .show(ui);
                                                            response.widget_info(|| {
                                                                egui::WidgetInfo::labeled(
                                                                    egui::Role::Button,
                                                                    true,
                                                                    root.token.clone(),
                                                                )
                                                            });
                                                            if response.clicked() {
                                                                root_pick =
                                                                    Some(root.token.clone());
                                                            }
                                                        }
                                                    });
                                                ui.label(
                                                    RichText::new(t!("↑↓ 选择 · Enter 插入"))
                                                        .font(theme.font_id(TextRole::Caption))
                                                        .color(palette.label_tertiary),
                                                );
                                            });
                                    })
                                    .response;
                                    if let Some(pos) = click_pos {
                                        if !response.rect.contains(pos) {
                                            self.root_mention_dismissed = Some(query.clone());
                                        }
                                    }
                                }
                                if let Some(token) = root_pick {
                                    insert_workspace_root_mention(&mut self.draft, start, &token);
                                    self.root_mention_dismissed = None;
                                    self.refocus_composer = true;
                                    let edit_id = ui.make_persistent_id("native-composer-input");
                                    if let Some(mut state) =
                                        egui::TextEdit::load_state(ui.ctx(), edit_id)
                                    {
                                        let cursor =
                                            egui::text::CCursor::new(self.draft.chars().count());
                                        state.cursor.set_char_range(Some(
                                            egui::text::CCursorRange::one(cursor),
                                        ));
                                        state.store(ui.ctx(), edit_id);
                                    }
                                }
                            }
                            if let Some(query) = slash_query.clone() {
                                if self.slash_dismissed.as_deref() != Some(query.as_str())
                                    && !matches.is_empty()
                                {
                                    let response = egui::Area::new(
                                        ui.make_persistent_id("native-slash-popover"),
                                    )
                                    .order(egui::Order::Foreground)
                                    .fixed_pos(picker_pos)
                                    .pivot(egui::Align2::LEFT_BOTTOM)
                                    .constrain_to(ui.ctx().content_rect())
                                    .show(ui.ctx(), |ui| {
                                        let max_w = composer_width.max(240.0);
                                        ui.set_max_width(max_w.min(460.0));
                                        WorkspacePane::new()
                                            .floating(true)
                                            .padding(6, 6)
                                            .margin(0, 0)
                                            .frame(&theme)
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width().min(440.0));
                                                for (index, skill) in matches.iter().enumerate() {
                                                    let active = index == selected.1;
                                                    let (rect, response) = ui.allocate_exact_size(
                                                        egui::Vec2::new(ui.available_width(), 32.0),
                                                        egui::Sense::click(),
                                                    );
                                                    let painter = ui.painter();
                                                    if active || response.hovered() {
                                                        painter.rect_filled(
                                                            rect,
                                                            egui::CornerRadius::same(
                                                                theme.radius.button,
                                                            ),
                                                            if active {
                                                                palette.accent_tint
                                                            } else {
                                                                palette.surface_inset_hover
                                                            },
                                                        );
                                                    }
                                                    let icon_color = if active {
                                                        palette.accent
                                                    } else {
                                                        palette.label_tertiary
                                                    };
                                                    Icon::Star.paint(
                                                        painter,
                                                        egui::Rect::from_center_size(
                                                            egui::Pos2::new(
                                                                rect.left() + 14.0,
                                                                rect.center().y,
                                                            ),
                                                            egui::Vec2::splat(13.0),
                                                        ),
                                                        icon_color,
                                                    );
                                                    let name = format!("/{}", skill.id);
                                                    let name_galley = painter.layout_no_wrap(
                                                        name.clone(),
                                                        theme.font_id(TextRole::MonoSmall),
                                                        palette.label_primary,
                                                    );
                                                    painter.galley(
                                                        egui::Pos2::new(
                                                            rect.left() + 28.0,
                                                            rect.center().y
                                                                - name_galley.size().y / 2.0,
                                                        ),
                                                        name_galley.clone(),
                                                        palette.label_primary,
                                                    );
                                                    let desc_x = rect.left()
                                                        + 28.0
                                                        + name_galley.size().x
                                                        + 10.0;
                                                    let desc = crate::modules::ellipsized(
                                                        ui,
                                                        skill.description.as_str(),
                                                        theme.font_id(TextRole::Caption),
                                                        palette.label_tertiary,
                                                        (rect.right() - 10.0 - desc_x).max(0.0),
                                                    );
                                                    painter.galley(
                                                        egui::Pos2::new(
                                                            desc_x,
                                                            rect.center().y - desc.size().y / 2.0,
                                                        ),
                                                        desc,
                                                        palette.label_tertiary,
                                                    );
                                                    response.widget_info(|| {
                                                        egui::WidgetInfo::labeled(
                                                            egui::Role::Button,
                                                            true,
                                                            name.clone(),
                                                        )
                                                    });
                                                    if response.clicked() {
                                                        pick = Some(skill.id.clone());
                                                    }
                                                }
                                                ui.add_space(2.0);
                                                ui.label(
                                                    RichText::new(t!("↑↓ 选择 · Enter 插入"))
                                                        .font(
                                                            danmo_ui::theme(ui.ctx())
                                                                .font_id(TextRole::Caption),
                                                        )
                                                        .color(palette.label_tertiary),
                                                );
                                            });
                                    })
                                    .response;
                                    if let Some(pos) = click_pos {
                                        if !response.rect.contains(pos) {
                                            self.slash_dismissed = Some(query);
                                        }
                                    }
                                    if let Some(id) = pick {
                                        if !self.summon_skills.contains(&id) {
                                            self.summon_skills.push(id);
                                        }
                                        self.draft.clear();
                                    }
                                }
                            }

                            self.refocus_composer = false;
                            submitted = result.submitted;
                            queued = result.queued;
                            if result.stop_requested {
                                stop_turn = running_turn;
                            }
                            if let Some(id) = remove_skill {
                                toggle_skill_token(&mut self.summon_skills, &id);
                            }
                            if let Some(id) = remove_expert {
                                self.summon_experts.remove(&id);
                            }
                        });
                        ui.add_space(16.0);
                    });
                    ui.set_opacity(1.0);
                    ui.add_space(8.0);
                });
            if let Some(action) = pending_action {
                self.mutate_pending(action);
            }
            self.composer_height = composer_area.response.rect.height();
            if let Some(turn) = stop_turn {
                self.cancel_running_turn(turn);
            }
        }
        if let Some(turn) = drill_request {
            if self.drill_stack.last() != Some(&turn) {
                self.drill_stack.push(turn);
            }
        }
        for action in decisions {
            self.perform_action(action);
        }
        if submitted {
            self.send();
        } else if queued {
            self.queue_draft();
        }

        let mut actions = Vec::new();
        egui::CentralPanel::default()
            .frame(
                WorkspacePane::new()
                    .column(true)
                    .fill(palette.bg_page)
                    .padding(8, 8)
                    .frame(&theme),
            )
            .show(root, |ui| {
                if self.module == Module::Settings {
                    self.settings_view(ui, &theme);
                    return;
                }
                if self.module != Module::Sessions {
                    self.module_view(ui, &theme);
                    return;
                }
                if self.right_maximized && self.inspector_open {
                    return;
                }
                if self.compose_open {
                    self.compose_workspace(ui, &theme);
                    return;
                }
                ui.add_space(16.0);
                ui.horizontal_top(|ui| {
                    let content_width = (ui.available_width() - 48.0).clamp(180.0, 696.0);
                    let gutter = ((ui.available_width() - content_width) / 2.0).max(0.0);
                    ui.add_space(gutter);
                    ui.vertical(|ui| {
                        ui.set_max_width(content_width);
                        self.session_header(ui, &theme);
                        if let Some(error) = &self.error {
                            Notice::danger(t!("后端请求失败")).body(error).show(ui);
                            ui.add_space(8.0);
                        }
                    });
                });
                let timeline_id = format!(
                    "native-timeline-{}",
                    self.selected.as_deref().unwrap_or("none")
                );
                let mut timeline_scroll = ScrollArea::vertical()
                    .id_salt(timeline_id)
                    .auto_shrink([false, false])
                    .animated(false)
                    .stick_to_bottom(self.timeline_follow && !self.had_pending);
                if self.timeline_scroll_to_bottom {
                    timeline_scroll = timeline_scroll.vertical_scroll_offset(10_000_000.0);
                }
                let timeline_output = timeline_scroll.show(ui, |ui| {
                    ui.add_space(8.0);
                    ui.horizontal_top(|ui| {
                        let content_width = (ui.available_width() - 48.0).clamp(180.0, 696.0);
                        let gutter = ((ui.available_width() - content_width) / 2.0).max(0.0);
                        ui.add_space(gutter);
                        ui.vertical(|ui| {
                            ui.set_max_width(content_width);
                            self.timeline(ui, &theme, &mut actions);
                            ui.add_space(self.composer_height + 24.0);
                        });
                    });
                });
                let max_offset =
                    (timeline_output.content_size.y - timeline_output.inner_rect.height()).max(0.0);
                let bottom_distance =
                    (max_offset - timeline_output.state.clamped_offset().y).max(0.0);
                self.timeline_follow = bottom_distance <= 120.0;
                if self.timeline_scroll_to_bottom
                    && (!self.loading_session && !self.events.is_empty())
                {
                    self.timeline_scroll_to_bottom = false;
                }
            });
        for action in actions {
            self.perform_action(action);
        }

        if new_project_request {
            self.project_name.clear();
            self.project_directory.clear();
            self.project_accessible_directories.clear();
            self.project_busy = false;
            self.project_open = true;
        }
        if let Some((path, diff)) = self.ai_diff.clone() {
            let mut open = true;
            let mut apply_selected = false;
            let mut apply_all = false;
            let hunks = split_hunks(&diff.patch);
            danmo_ui::widgets::Dialog::new("native-ai-diff", t!("AI 审查 diff"))
                .width(720.0)
                .show(&ctx, &mut open, |ui| {
                    ui.label(
                        RichText::new(path.as_str())
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_secondary),
                    );
                    ui.add_space(6.0);
                    ScrollArea::vertical()
                        .id_salt("native-ai-diff-scroll")
                        .max_height(380.0)
                        .show(ui, |ui| {
                            if hunks.is_empty() {
                                render_patch(ui, &theme, &diff);
                            }
                            for (index, hunk) in hunks.iter().enumerate() {
                                let mut accepted =
                                    self.ai_hunks.get(index).copied().unwrap_or(true);
                                ui.horizontal(|ui| {
                                    if Checkbox::new(
                                        &mut accepted,
                                        format!("Hunk {}", index + 1).as_str(),
                                    )
                                    .show(ui)
                                    .changed()
                                    {
                                        if let Some(slot) = self.ai_hunks.get_mut(index) {
                                            *slot = accepted;
                                        }
                                    }
                                });
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(crate::modules::truncate(hunk.as_str(), 400))
                                            .font(theme.font_id(TextRole::MonoSmall))
                                            .color(theme.palette.label_secondary),
                                    )
                                    .selectable(true)
                                    .wrap(),
                                );
                                ui.add_space(6.0);
                            }
                        });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if Button::primary(t!("接受所选")).show(ui).clicked() {
                            apply_selected = true;
                        }
                        if Button::new(t!("全部接受")).show(ui).clicked() {
                            apply_all = true;
                        }
                    });
                });
            if !open {
                self.ai_diff = None;
            } else if apply_all {
                self.ai_diff = None;
                self.ai_apply_selected(path, Vec::new(), true);
            } else if apply_selected {
                let indexes: Vec<i64> = self
                    .ai_hunks
                    .iter()
                    .enumerate()
                    .filter(|(_, accepted)| **accepted)
                    .map(|(index, _)| index as i64)
                    .collect();
                self.ai_diff = None;
                self.ai_apply_selected(path, indexes, false);
            }
        }
        if self.sidebar_keep_focus {
            // A keyboard walk owns the search box until Enter moves on.
            if let Some(id) = self.sidebar_search_id {
                ctx.memory_mut(|memory| memory.request_focus(id));
            }
            self.sidebar_keep_focus = false;
        }
        self.show_sidebar_dialogs(&ctx);
        // Menus register as open while they are drawn, so the next frame's
        // Escape check reads what this frame showed.
        self.popup_open_last_frame = ctx.any_popup_open();
        self.toasts.show(&ctx);
        if self.rail_toggle_requested {
            self.rail_toggle_requested = false;
            let window_w = ctx.content_rect().width();
            let narrow = window_w
                < 200.0
                    + CENTER_PANEL_MIN_W
                    + if self.inspector_open {
                        panel_floor()
                    } else {
                        0.0
                    };
            if narrow && (self.rail_collapsed || !self.rail_keep_open) {
                self.rail_collapsed = false;
                self.rail_keep_open = true;
            } else {
                self.rail_collapsed = !self.rail_collapsed;
                self.rail_keep_open = false;
            }
        }
        let prefs = crate::prefs::Prefs {
            rail_collapsed: self.rail_collapsed,
            right_tab: self.right_tab,
            right_tabs: self.right_tabs.clone(),
            panel_open: self.inspector_open,
            session_view: 0,
            fold_tools: self.traj_fold_tools,
            theme_id: self.theme_id.to_owned(),
            theme_scheme: Some(self.theme_scheme.name().to_owned()),
            theme_dark: self.theme_dark,
            centre_width: self.centre_width,
            centre_widths: HashMap::new(),
            zoom_percent: self.zoom_percent,
            reduce_motion: self.reduce_motion,
            sidebar_material: self.sidebar_material,
        };
        if prefs != self.prefs_saved {
            crate::prefs::save(&prefs);
            self.prefs_saved = prefs;
        }
    }

    fn compose_workspace(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let palette = theme.palette;
        let reserved_bottom = self.composer_height + 28.0;
        let available_height = (ui.available_height() - reserved_bottom).max(260.0);
        let content_width = (ui.available_width() - 48.0).clamp(280.0, 720.0);
        let gutter = ((ui.available_width() - content_width) / 2.0).max(0.0);
        if let Some(error) = self.error.clone() {
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.add_space(gutter);
                ui.vertical(|ui| {
                    ui.set_max_width(content_width);
                    Notice::danger(t!("后端请求失败"))
                        .body(error.as_str())
                        .show(ui);
                });
            });
        }
        let content_height = 380.0;
        let top = ((available_height - content_height) * 0.42).max(18.0);
        ui.add_space(top);
        let mut picked: Option<&'static str> = None;
        ui.horizontal(|ui| {
            ui.add_space(gutter);
            ui.vertical(|ui| {
                ui.set_width(content_width);
                let project = self.compose_project_label();
                let project_label = project.as_deref().unwrap_or(t!("选择项目"));
                let pill_font = theme.font_id(TextRole::Caption);
                let pill_galley = ui.painter().layout_no_wrap(
                    project_label.to_owned(),
                    pill_font,
                    palette.label_secondary,
                );
                let pill_width = 12.0 + 14.0 + 6.0 + pill_galley.size().x + 12.0;
                ui.vertical_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(
                        egui::Vec2::new(pill_width, 28.0),
                        egui::Sense::hover(),
                    );
                    let painter = ui.painter();
                    painter.rect(
                        rect,
                        egui::CornerRadius::same(theme.radius.pill),
                        palette.surface_inset,
                        egui::Stroke::new(1.0, palette.border_subtle),
                        egui::StrokeKind::Inside,
                    );
                    let icon_rect = egui::Rect::from_min_size(
                        egui::Pos2::new(rect.left() + 12.0, rect.center().y - 7.0),
                        egui::Vec2::splat(14.0),
                    );
                    Icon::Folder.paint(painter, icon_rect, palette.label_tertiary);
                    painter.galley(
                        egui::Pos2::new(
                            rect.left() + 12.0 + 14.0 + 6.0,
                            rect.center().y - pill_galley.size().y / 2.0,
                        ),
                        pill_galley,
                        palette.label_secondary,
                    );
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new(t!("开始新会话"))
                            .font(theme.font_id(TextRole::Display))
                            .strong()
                            .color(palette.label_primary),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(t!(
                            "描述目标，选择项目与模型，Agent 会在工作区执行并展示 Trace。"
                        ))
                        .font(theme.font_id(TextRole::Nav))
                        .color(palette.label_secondary),
                    );
                    ui.add_space(24.0);
                });
                let suggestions: [(&'static str, &'static str, Icon); 4] = [
                    (
                        t!("梳理当前项目结构并给出改进建议"),
                        t!("快速了解代码库结构、入口与可改进之处"),
                        Icon::Sparkles,
                    ),
                    (
                        t!("查找并解释最近改动相关的核心代码"),
                        t!("定位改动涉及的实现、调用链与影响范围"),
                        Icon::Search,
                    ),
                    (
                        t!("写一份简短的任务计划，再逐步实现"),
                        t!("先拆解任务与验收标准，再开始编码"),
                        Icon::List,
                    ),
                    (
                        t!("检查当前未提交的改动并总结风险"),
                        t!("审阅工作区变更，找出潜在回归与遗漏"),
                        Icon::GitBranch,
                    ),
                ];
                let columns = if content_width >= 460.0 { 2 } else { 1 };
                let gap = 12.0;
                let card_width = if columns == 2 {
                    ((content_width - gap) / 2.0).floor()
                } else {
                    content_width
                };
                for row in suggestions.chunks(columns) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for (title, description, icon) in row {
                            let (rect, response) = ui.allocate_exact_size(
                                egui::Vec2::new(card_width, 98.0),
                                egui::Sense::click(),
                            );
                            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
                            response.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Button, true, *title)
                            });
                            let hovered = response.hovered();
                            let fill = if hovered {
                                palette.surface_inset_hover
                            } else {
                                palette.surface_inset
                            };
                            let border = if hovered {
                                palette.accent_border
                            } else {
                                palette.border_subtle
                            };
                            let painter = ui.painter();
                            painter.rect(
                                rect,
                                egui::CornerRadius::same(theme.radius.card),
                                fill,
                                egui::Stroke::new(1.0, border),
                                egui::StrokeKind::Inside,
                            );
                            let icon_box = egui::Rect::from_min_size(
                                rect.min + egui::Vec2::new(16.0, 16.0),
                                egui::Vec2::splat(26.0),
                            );
                            painter.rect_filled(
                                icon_box,
                                egui::CornerRadius::same(8),
                                palette.accent_tint,
                            );
                            icon.paint(painter, icon_box.shrink(7.0), palette.accent);
                            let text_x = rect.left() + 16.0;
                            let max_text_width = (rect.width() - 32.0).max(40.0);
                            let title_galley = crate::modules::ellipsized(
                                ui,
                                title,
                                theme.font_id(TextRole::Body),
                                palette.label_primary,
                                max_text_width,
                            );
                            painter.galley(
                                egui::Pos2::new(text_x, rect.top() + 50.0),
                                title_galley,
                                palette.label_primary,
                            );
                            let desc_galley = crate::modules::ellipsized(
                                ui,
                                description,
                                theme.font_id(TextRole::Caption),
                                palette.label_tertiary,
                                max_text_width,
                            );
                            painter.galley(
                                egui::Pos2::new(text_x, rect.top() + 73.0),
                                desc_galley,
                                palette.label_tertiary,
                            );
                            if hovered {
                                Icon::ArrowRight.paint(
                                    painter,
                                    egui::Rect::from_min_size(
                                        egui::Pos2::new(rect.right() - 24.0, rect.top() + 16.0),
                                        egui::Vec2::splat(14.0),
                                    ),
                                    palette.accent,
                                );
                            }
                            if response.clicked() {
                                picked = Some(*title);
                            }
                        }
                    });
                    ui.add_space(gap);
                }
                ui.add_space(2.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(t!("准备就绪 — 在下方 Composer 输入并发送。"))
                            .font(theme.font_id(TextRole::Caption))
                            .color(palette.label_tertiary),
                    );
                });
            });
        });
        if let Some(suggestion) = picked {
            self.draft = suggestion.to_owned();
        }
    }

    fn ai_show_diff(&mut self, turn_id: String, path: String) {
        let Some(session) = self.selected.clone() else {
            return;
        };
        if !self.network {
            self.ai_diff = Some((
                path.clone(),
                GitDiffDto {
                    path: path.clone(),
                    patch: "@@ -1,2 +1,2 @@\n-old line\n+new line\n".to_owned(),
                    ..Default::default()
                },
            ));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            match api.ai_review_diff(&session, &turn_id, &path) {
                Ok(diff) => {
                    let _ = tx.send(Loaded::AiDiff { path, diff });
                }
                Err(error) => {
                    let _ = tx.send(Loaded::Toast {
                        success: false,
                        message: error,
                    });
                }
            }
            ctx.request_repaint();
        });
    }

    fn ai_revert(&mut self, turn_id: String, path: String) {
        let Some(session) = self.selected.clone() else {
            return;
        };
        if !self.network {
            self.toasts.success(&self.ctx, t!("已还原（演示数据）"));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.ai_review_revert(&session, &turn_id, &path) {
                Ok(()) => Loaded::Toast {
                    success: true,
                    message: crate::i18n::fill(t!("已还原 {path}"), &[("path", path.to_owned())]),
                },
                Err(error) => Loaded::Toast {
                    success: false,
                    message: error,
                },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn ai_apply_selected(&mut self, path: String, indexes: Vec<i64>, accept_all: bool) {
        let Some(session) = self.selected.clone() else {
            return;
        };
        let turn_id = self
            .file_changes
            .value()
            .and_then(|changes| {
                changes
                    .iter()
                    .find(|change| change.path == path)
                    .map(|change| change.turn_id.clone())
            })
            .or_else(|| self.turns.last().map(|turn| turn.id.clone()))
            .unwrap_or_default();
        if !self.network {
            self.toasts.success(&self.ctx, t!("已接受（演示数据）"));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.ai_review_apply(&session, &turn_id, &path, accept_all, &indexes)
            {
                Ok(()) => Loaded::Toast {
                    success: true,
                    message: crate::i18n::fill(t!("已接受 {path}"), &[("path", path.to_owned())]),
                },
                Err(error) => Loaded::Toast {
                    success: false,
                    message: error,
                },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn ai_apply(&mut self, turn_id: String, path: String) {
        let Some(session) = self.selected.clone() else {
            return;
        };
        if !self.network {
            self.toasts.success(&self.ctx, t!("已接受（演示数据）"));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.ai_review_apply(&session, &turn_id, &path, true, &[]) {
                Ok(()) => Loaded::Toast {
                    success: true,
                    message: format!("已接受 {path}"),
                },
                Err(error) => Loaded::Toast {
                    success: false,
                    message: error,
                },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn download_session_export(&self, session: String) {
        let (api, tx, ctx) = (self.api.clone(), self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            use std::io::Write;
            let result = api.session_export(&session).and_then(|data| {
                let path = dirs_download().join(format!(
                    "danmo-session-{}.jsonl",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis()
                ));
                let mut options = std::fs::OpenOptions::new();
                options.create_new(true).write(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                let mut file = options.open(&path).map_err(|e| e.to_string())?;
                file.write_all(&data).map_err(|e| e.to_string())?;
                Ok(t!("已保存 {}").replace("{}", &path.display().to_string()))
            });
            let _ = tx.send(Loaded::Toast {
                success: result.is_ok(),
                message: result.unwrap_or_else(|e| e),
            });
            ctx.request_repaint();
        });
    }

    fn download_turn_log_for(&mut self, turn: String) {
        let Some(session) = self.selected.clone() else {
            return;
        };
        if !self.network {
            self.toasts.success(&self.ctx, t!("已下载日志（演示数据）"));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.turn_log_bytes(&session, &turn) {
                Ok(bytes) => {
                    let dir = dirs_download();
                    let path = dir.join(format!("danmo-{turn}.zip"));
                    match std::fs::write(&path, bytes) {
                        Ok(()) => Loaded::Toast {
                            success: true,
                            message: t!("已保存 {}").replace("{}", &path.display().to_string()),
                        },
                        Err(error) => Loaded::Toast {
                            success: false,
                            message: crate::i18n::fill(
                                t!("写入失败：{error}"),
                                &[("error", error.to_string())],
                            ),
                        },
                    }
                }
                Err(error) => Loaded::Toast {
                    success: false,
                    message: error,
                },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn create_snapshots(&mut self) {
        let Some(session) = self.selected.clone() else {
            return;
        };
        let Some(turn) = self.turns.last().map(|turn| turn.id.clone()) else {
            self.toasts.danger(&self.ctx, t!("没有可快照的回合"));
            return;
        };
        let paths: Vec<String> = self
            .file_changes
            .value()
            .map(|changes| changes.iter().map(|c| c.path.clone()).collect())
            .unwrap_or_default();
        if paths.is_empty() {
            self.toasts.danger(&self.ctx, t!("本回合没有文件变更"));
            return;
        }
        if !self.network {
            self.toasts.success(&self.ctx, t!("已创建快照（演示数据）"));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.create_snapshots(&session, &turn, &paths) {
                Ok(()) => Loaded::Toast {
                    success: true,
                    message: t!("已快照 {} 个文件").replace("{}", &paths.len().to_string()),
                },
                Err(error) => Loaded::Toast {
                    success: false,
                    message: error,
                },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn load_right_tab(&mut self, tab: usize) {
        if tab == TAB_CHANGES && self.changes.is_none() && !self.changes_loading {
            self.load_changes();
        }
        if tab == TAB_MEMORY {
            self.load_memories();
        }
        if tab == TAB_TABLES {
            self.load_tables();
        }
    }

    /// Open (or focus) a right-column panel tab.
    fn open_right_tab(&mut self, tab: usize) {
        if !self.right_tabs.contains(&tab) {
            self.right_tabs.push(tab);
        }
        self.right_tab = tab;
        self.inspector_open = true;
        self.load_right_tab(tab);
    }

    /// Close one panel tab and focus its nearest neighbour.
    fn close_right_tab(&mut self, tab: usize) {
        let Some(index) = self.right_tabs.iter().position(|value| *value == tab) else {
            return;
        };
        self.right_tabs.remove(index);
        if self.right_tabs.is_empty() {
            self.right_maximized = false;
        }
        if self.right_tab == tab {
            let next = index.min(self.right_tabs.len().saturating_sub(1));
            self.right_tab = self.right_tabs.get(next).copied().unwrap_or(TAB_PLAN);
        }
    }

    fn right_tab_count(&mut self, tab: usize) -> usize {
        match tab {
            TAB_PLAN => self
                .plan_doc_resolved()
                .map(|doc| doc.todos.len())
                .unwrap_or(0),
            TAB_MEMORY => self.memories.value().map(|items| items.len()).unwrap_or(0),
            TAB_TABLES => self.tables.value().map(|items| items.len()).unwrap_or(0),
            TAB_CHANGES => self
                .changes
                .as_ref()
                .map(|changes| changes.changes.len())
                .unwrap_or(0),
            _ => 0,
        }
    }

    fn activity_state_for(&self, session: &SessionDto) -> &'static str {
        if self.selected.as_deref() == Some(session.id.as_str()) && !self.compose_open {
            let pending_approval = self
                .events
                .iter()
                .any(|event| event.kind == "permission.ask" && !self.approval_closed(event));
            let pending_ask = self
                .events
                .iter()
                .any(|event| event.kind == "ask_user.pending" && !self.ask_closed(event));
            if pending_approval || pending_ask {
                if pending_approval {
                    return "awaiting_approval";
                }
                return "awaiting_ask";
            }
            let running = self
                .activity
                .get(&session.id)
                .and_then(|activity| activity.running_turn_id.as_ref())
                .is_some()
                || self
                    .turns
                    .iter()
                    .any(|turn| turn.status == "running" && !turn.nested);
            if running {
                return "running";
            }
        }
        match self
            .activity
            .get(&session.id)
            .map(|activity| activity.state.as_str())
        {
            Some("running") => "running",
            Some("awaiting_approval") => "awaiting_approval",
            Some("awaiting_ask") => "awaiting_ask",
            _ => "idle",
        }
    }

    fn session_state_for(&self, session: &SessionDto) -> (Tone, &'static str) {
        match self.activity_state_for(session) {
            "running" => (Tone::Accent, t!("运行中")),
            "awaiting_approval" => (Tone::Warning, t!("等待审批")),
            "awaiting_ask" => (Tone::Warning, t!("等待回答")),
            _ => match session.status.as_str() {
                "running" => (Tone::Accent, t!("运行中")),
                "failed" | "error" => (Tone::Danger, t!("失败")),
                "cancelled" | "canceled" => (Tone::Warning, t!("已取消")),
                "completed" => (Tone::Success, ""),
                _ => (Tone::Neutral, ""),
            },
        }
    }

    fn session_usage_summary(&mut self) -> UsageSummary {
        let live = usage_summary_from_events(&self.events);
        if live.call_count > 0 {
            return live;
        }
        self.session_usage
            .value()
            .map(|usage| usage.summary.clone())
            .unwrap_or_default()
    }

    fn latest_prompt_tokens(&self, summary: &UsageSummary) -> i64 {
        self.events
            .iter()
            .rev()
            .filter(|event| event.kind == "llm.usage")
            .find_map(|event| event.payload["promptTokens"].as_i64())
            .unwrap_or(summary.max_prompt_tokens)
    }

    fn model_context_window(&mut self, model_id: &str) -> i64 {
        let base = split_model_effort(model_id).0;
        let parts: Vec<&str> = base.splitn(3, '/').collect();
        let bare = if parts.len() >= 2 {
            parts[1]
        } else {
            base.as_str()
        };
        let lower_full = base.to_lowercase();
        let lower_bare = bare.to_lowercase();
        self.models
            .iter()
            .find_map(|model| {
                let id = model.id.to_lowercase();
                let name = model.name.to_lowercase();
                if id != lower_full && id != lower_bare && name != lower_bare {
                    return None;
                }
                Some(model.context_window).filter(|value| *value > 0)
            })
            .unwrap_or(128_000)
    }

    fn session_usage_chip(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let summary = self.session_usage_summary();
        if summary.total_tokens <= 0 && summary.prompt_tokens <= 0 && summary.call_count <= 0 {
            return;
        }
        let palette = theme.palette;
        let ctx = ui.ctx().clone();
        let popup_id = egui::Id::unique(USAGE_POPUP_ID);
        let mut open = egui::Popup::is_id_open(&ctx, popup_id);
        let hit = cache_hit_percent(&summary);
        let cache_text = match hit {
            Some(percent) => format!("{} {}%", t!("缓存"), percent),
            None => format!("{} —", t!("缓存")),
        };
        let text = format!(
            "Σ {} · {}",
            crate::modules::format_compact(summary.total_tokens),
            cache_text
        );
        let color = if open {
            palette.label_primary
        } else {
            palette.label_secondary
        };
        let galley = ui
            .painter()
            .layout_no_wrap(text, theme.font_id(TextRole::Caption), color);
        let (rect, response) = ui.allocate_exact_size(
            egui::Vec2::new(galley.size().x + 18.0, 24.0),
            egui::Sense::click(),
        );
        let hovered_or_open = response.hovered() || open;
        if hovered_or_open {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(6), palette.surface_inset);
        }
        ui.painter().galley(
            egui::Pos2::new(rect.left() + 9.0, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, t!("会话用量")));
        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(t!("会话用量"));
        if response.clicked() {
            if open {
                egui::Popup::close_id(&ctx, popup_id);
            } else {
                egui::Popup::open_id(&ctx, popup_id);
            }
            open = !open;
        }
        if !open {
            return;
        }
        let model_id = self
            .current()
            .and_then(|session| session.model_id.clone())
            .unwrap_or_default();
        let window = self.model_context_window(&model_id);
        let latest = self.latest_prompt_tokens(&summary);
        let percent = if window > 0 {
            ((latest as f64 / window as f64) * 100.0).round() as i64
        } else {
            0
        };
        let turns = if summary.turn_count > 0 {
            summary.turn_count
        } else {
            self.turns.len() as i64
        };
        let frame = egui::Frame::new()
            .fill(palette.bg_popover)
            .stroke(egui::Stroke::new(1.0, palette.elevation_ring))
            .corner_radius(egui::CornerRadius::same(8))
            .inner_margin(egui::Margin::same(12))
            .shadow(egui::epaint::Shadow {
                offset: [0, 16],
                blur: 32,
                spread: 0,
                color: palette.shadow_far,
            });
        let mut open_details = false;
        egui::Popup::new(popup_id, ctx.clone(), &response, response.layer_id)
            .open_memory(None)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .width(300.0)
            .frame(frame)
            .show(|ui| {
                ui.set_width(276.0);
                ui.label(
                    RichText::new(t!("会话用量"))
                        .font(theme.medium_font(13.0))
                        .strong()
                        .color(palette.label_primary),
                );
                ui.add_space(6.0);
                inspector_kv(
                    ui,
                    t!("总 Tokens"),
                    &crate::modules::format_compact(summary.total_tokens),
                );
                inspector_kv(
                    ui,
                    t!("输入 / 输出"),
                    &format!(
                        "{} / {}",
                        crate::modules::format_compact(summary.prompt_tokens),
                        crate::modules::format_compact(summary.completion_tokens)
                    ),
                );
                inspector_kv(
                    ui,
                    t!("缓存命中率"),
                    &hit.map(|value| format!("{value}%"))
                        .unwrap_or_else(|| "—".to_owned()),
                );
                if summary.cache_read_tokens > 0 {
                    inspector_kv(
                        ui,
                        t!("缓存读取"),
                        &crate::modules::format_compact(summary.cache_read_tokens),
                    );
                }
                if summary.cache_creation_tokens > 0 {
                    inspector_kv(
                        ui,
                        t!("缓存写入"),
                        &crate::modules::format_compact(summary.cache_creation_tokens),
                    );
                }
                inspector_kv(
                    ui,
                    t!("调用 / 回合"),
                    &format!("{} / {}", summary.call_count, turns),
                );
                if summary.avg_turn_tokens > 0 {
                    inspector_kv(
                        ui,
                        t!("平均每回合"),
                        &crate::modules::format_compact(summary.avg_turn_tokens),
                    );
                }
                if summary.max_prompt_tokens > 0 {
                    inspector_kv(
                        ui,
                        t!("峰值输入"),
                        &crate::modules::format_compact(summary.max_prompt_tokens),
                    );
                }
                inspector_kv(
                    ui,
                    t!("上下文"),
                    &format!(
                        "{} / {} · {}%",
                        crate::modules::format_compact(latest),
                        crate::modules::format_compact(window),
                        percent
                    ),
                );
                if !model_id.is_empty() {
                    inspector_kv(ui, t!("模型"), &model_id);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if Button::new(t!("查看用量详情"))
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                    {
                        open_details = true;
                    }
                });
            });
        if open_details {
            egui::Popup::close_id(&ctx, popup_id);
            self.open_right_tab(TAB_INSPECTOR);
        }
    }

    /// The newest non-nested turn owns the session lifecycle; nested child
    /// turns never drive the header status or resume affordance.
    fn latest_root_turn(&self) -> Option<&TurnDto> {
        self.turns.iter().rev().find(|turn| !turn.nested)
    }

    fn resumable_turn_id(&self) -> Option<String> {
        self.latest_root_turn()
            .filter(|turn| {
                matches!(
                    turn.status.as_str(),
                    "failed" | "cancelled" | "canceled" | "error" | "paused"
                )
            })
            .map(|turn| turn.id.clone())
    }

    fn session_header(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let Some(session) = self.current().cloned() else {
            return;
        };
        let running_turn = self
            .activity
            .get(&session.id)
            .and_then(|activity| activity.running_turn_id.clone())
            .or_else(|| {
                self.turns
                    .iter()
                    .rev()
                    .find(|turn| !turn.nested && turn.status == "running")
                    .map(|turn| turn.id.clone())
            });
        let paused = self
            .latest_root_turn()
            .is_some_and(|t| t.status == "paused");
        let running_turn = running_turn.filter(|_| !paused);
        let resumable = self.resumable_turn_id();
        let mut resume = None;
        // The session title lives on the tab. This row keeps status and actions.
        ui.horizontal(|ui| {
            let compact = ui.available_width() < 560.0;
            let show_resume = running_turn.is_none() && resumable.is_some();
            let header_status = if running_turn.is_some() {
                "running"
            } else {
                self.latest_root_turn()
                    .map(|turn| turn.status.as_str())
                    .unwrap_or(session.status.as_str())
            };
            Badge::new(status_label(header_status))
                .tone(status_tone(header_status))
                .bordered(false)
                .show(ui);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.turn_busy {
                    Spinner::new().show(ui);
                }
                if let Some(turn) = running_turn.as_ref() {
                    if Button::new(t!("暂停"))
                        .size(ControlSize::Small)
                        .enabled(
                            !self.turn_busy
                                && !self
                                    .latest_root_turn()
                                    .is_some_and(|t| t.status == "pausing"),
                        )
                        .show(ui)
                        .clicked()
                    {
                        self.control_turn(turn.clone(), true);
                    }
                }
                if running_turn.is_none() {
                    if let Some(turn) = resumable.clone() {
                        if Button::new(if paused {
                            t!("继续运行")
                        } else {
                            t!("重试")
                        })
                        .icon(Icon::Play)
                        .size(ControlSize::Small)
                        .enabled(!self.turn_busy)
                        .show(ui)
                        .clicked()
                        {
                            resume = Some(turn);
                        }
                    }
                }
                if show_resume {
                    let (rule, _) =
                        ui.allocate_exact_size(egui::Vec2::new(9.0, 16.0), egui::Sense::hover());
                    ui.painter().rect_filled(
                        egui::Rect::from_center_size(rule.center(), egui::Vec2::new(1.0, 14.0)),
                        egui::CornerRadius::ZERO,
                        theme.palette.border_hairline,
                    );
                }
                MenuButton::new(t!("会话操作"))
                    .icon_only(true)
                    .show(ui, |ui| {
                        if menu_item(ui, t!("复制会话 ID"), Some(Icon::Copy), None, true).clicked()
                        {
                            self.ctx.copy_text(session.id.clone());
                            self.toasts.success(&self.ctx, t!("已复制会话 ID"));
                        }
                        if menu_item(ui, t!("导出会话 JSONL"), Some(Icon::Download), None, true)
                            .clicked()
                        {
                            self.download_session_export(session.id.clone());
                        }
                        menu_separator(ui);
                        if menu_item(ui, t!("创建快照"), Some(Icon::Check), None, true).clicked()
                        {
                            self.create_snapshots();
                        }
                    });
                if !compact {
                    self.session_usage_chip(ui, theme);
                }
            });
        });
        ui.add_space(16.0);
        if let Some(turn) = resume {
            self.resume_turn(turn);
        }
    }
    /// A child turn is identified either by the turns snapshot or by the
    /// live `delegate.started` event, whichever arrives first.
    fn is_child_turn_id(&self, turn_id: &str) -> bool {
        self.turns
            .iter()
            .any(|turn| turn.id == turn_id && turn.nested)
            || self.events.iter().any(|event| {
                event.kind == "delegate.started" && payload_str(event, "childTurnId") == turn_id
            })
    }

    fn timeline_nested_ids(&self, child_links: &HashMap<String, String>) -> HashSet<String> {
        let mut nested: HashSet<String> = self
            .turns
            .iter()
            .filter(|turn| turn.nested)
            .map(|turn| turn.id.clone())
            .collect();
        nested.extend(child_links.values().cloned());
        nested
    }

    fn record_child_turn_from_delegate(&mut self, session_id: &str, event: &EventDto) {
        let child = payload_str(event, "childTurnId");
        if child.is_empty() {
            return;
        }
        let agent = payload_str(event, "agentId");
        let goal = payload_str(event, "goal");
        if let Some(turn) = self.turns.iter_mut().find(|turn| turn.id == child) {
            turn.nested = true;
            if turn.agent_id.is_empty() {
                turn.agent_id = agent;
            }
            if turn.goal.is_empty() {
                turn.goal = goal;
            }
        } else {
            self.turns.push(TurnDto {
                id: child,
                session_id: session_id.to_owned(),
                status: "running".to_owned(),
                agent_id: agent,
                goal,
                nested: true,
            });
        }
    }

    /// Rebuild expensive event grouping only when the stream changes. In
    /// particular, do not deep-clone large tool output payloads on hover frames.
    fn ensure_timeline_cache(&mut self) {
        if self.timeline_cache.session == self.selected
            && self.timeline_cache.seq == self.last_seq
            && self.timeline_cache.event_len == self.events.len()
        {
            return;
        }
        let mut cache = TimelineCache {
            session: self.selected.clone(),
            seq: self.last_seq,
            event_len: self.events.len(),
            ..Default::default()
        };
        for event in &self.events {
            if event.kind.starts_with("tool.") {
                cache.latest_tool.insert(tool_key(event), event.seq);
            }
            if event.kind == "delegate.started" {
                let call = payload_str(event, "callId");
                let child = payload_str(event, "childTurnId");
                if !call.is_empty() && !child.is_empty() {
                    cache.child_links.insert(call, child);
                }
            }
        }

        // Web matches delegate cards to child turns by callId, else FIFO.
        let fifo: Vec<String> = self
            .events
            .iter()
            .filter(|event| event.kind == "delegate.started")
            .map(|event| payload_str(event, "childTurnId"))
            .filter(|child| !child.is_empty())
            .collect();
        let mut fifo_index = 0usize;
        for event in &self.events {
            if !event.kind.starts_with("tool.") || tool_name(event) != "delegate_agent" {
                continue;
            }
            let call = payload_str(event, "callId");
            if cache.child_links.contains_key(&call) {
                continue;
            }
            if let Some(child) = fifo.get(fifo_index) {
                cache
                    .child_links
                    .insert(format!("seq:{}", event.seq), child.clone());
                fifo_index += 1;
            }
        }

        let mut positions: HashMap<String, usize> = HashMap::new();
        for event in &self.events {
            if is_noise(&event.kind) {
                continue;
            }
            let key = event
                .turn_id
                .clone()
                .filter(|turn| !turn.is_empty())
                .unwrap_or_else(|| "turn".to_owned());
            let index = *positions.entry(key.clone()).or_insert_with(|| {
                cache.groups.push((key, Vec::new()));
                cache.groups.len() - 1
            });
            cache.groups[index].1.push((*event).clone());
        }
        self.timeline_cache = cache;
    }

    fn timeline(&mut self, ui: &mut egui::Ui, theme: &Theme, actions: &mut Vec<UiAction>) {
        self.load_session_extras();
        // Do not animate the SSE history replay as if it were live output.
        // The turns snapshot also supplies nested/root metadata, so rendering
        // before it arrives races and briefly exposes incorrect groups.
        if self.loading_session {
            for _ in 0..4 {
                Skeleton::new(ui.available_width() * 0.7, 14.0).show(ui);
                ui.add_space(8.0);
            }
            return;
        }
        if self.events.is_empty() {
            if !self.turns.is_empty() {
                ui.label(
                    RichText::new(t!("该会话没有缓冲事件，以下为 Turn 记录："))
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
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
                    ui.add_space(8.0);
                }
            } else {
                EmptyState::new(Icon::Sparkles, t!("没有可显示的内容"))
                    .description(t!("选择左侧会话，或刷新以读取后端数据。"))
                    .show(ui);
            }
            return;
        }

        self.ensure_timeline_cache();
        let latest_tool = self.timeline_cache.latest_tool.clone();
        let child_links = self.timeline_cache.child_links.clone();
        // Take the cached groups while rendering because event rows can mutate
        // product UI state. The complete, unfiltered cache is restored below.
        let groups = std::mem::take(&mut self.timeline_cache.groups);
        // The live delegate link is authoritative even before turns metadata
        // catches up, so a child turn can never leak into the root timeline.
        let nested = self.timeline_nested_ids(&child_links);
        let mut attention: HashSet<String> = HashSet::new();
        for event in &self.events {
            match event.kind.as_str() {
                "permission.ask" => {
                    let id = payload_str(event, "approvalId");
                    if !id.is_empty() && !self.approval_closed(event) {
                        if let Some(turn) = &event.turn_id {
                            attention.insert(turn.clone());
                        }
                    }
                }
                "ask_user.pending" => {
                    let mut id = payload_str(event, "askId");
                    if id.is_empty() {
                        id = payload_str(event, "callId");
                    }
                    if !id.is_empty() && !self.ask_closed(event) {
                        if let Some(turn) = &event.turn_id {
                            attention.insert(turn.clone());
                        }
                    }
                }
                _ => {}
            }
        }

        if !self.drill_stack.is_empty() {
            let drill_id = self.drill_stack.last().cloned().unwrap_or_default();
            let drill_turn = self.turns.iter().find(|turn| turn.id == drill_id).cloned();
            let agent = drill_turn
                .as_ref()
                .map(|turn| turn.agent_id.clone())
                .unwrap_or_default();
            let status = drill_turn
                .as_ref()
                .map(|turn| turn.status.clone())
                .unwrap_or_default();
            let goal = drill_turn
                .as_ref()
                .map(|turn| turn.goal.clone())
                .filter(|goal| !goal.is_empty())
                .unwrap_or_else(|| drill_id.clone());
            egui::Frame::new()
                .fill(theme.palette.surface_inset)
                .corner_radius(egui::CornerRadius::same(theme.radius.card))
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        if Button::new(t!("返回全部回合"))
                            .icon(Icon::ChevronLeft)
                            .variant(ButtonVariant::Ghost)
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            self.drill_stack.clear();
                        }
                        ui.label(
                            RichText::new("/")
                                .font(theme.font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                        );
                        ui.label(
                            RichText::new(t!("专家回合"))
                                .font(theme.font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                        );
                        if !agent.is_empty() {
                            Badge::new(agent.as_str())
                                .tone(Tone::Accent)
                                .bordered(false)
                                .show(ui);
                        }
                        let goal_max = (ui.available_width() - 90.0).max(80.0);
                        let shown = clamp_text_width(
                            ui,
                            goal.as_str(),
                            &theme.font_id(TextRole::Body),
                            goal_max,
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(shown)
                                    .font(theme.font_id(TextRole::Body))
                                    .color(theme.palette.label_primary),
                            )
                            .truncate(),
                        )
                        .on_hover_text(goal.as_str());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !status.is_empty() {
                                Badge::new(status_label(status.as_str()))
                                    .tone(status_tone(status.as_str()))
                                    .bordered(false)
                                    .show(ui);
                            }
                            if self.drill_stack.len() > 1
                                && Button::new(t!("上一层"))
                                    .size(ControlSize::Small)
                                    .show(ui)
                                    .clicked()
                            {
                                self.drill_stack.pop();
                            }
                        });
                    });
                });
            ui.add_space(8.0);
            let drill = self.drill_stack.last().cloned().unwrap_or_default();
            if !groups.iter().any(|(key, _)| key == &drill) {
                EmptyState::new(Icon::Sparkles, t!("该专家回合还没有事件"))
                    .description(t!("返回全部回合查看上下文。"))
                    .show(ui);
                self.timeline_cache.groups = groups;
                return;
            }
        }

        let drill_filter = self.drill_stack.last().cloned();
        for (key, events) in groups.iter().filter(|(key, _)| match &drill_filter {
            Some(drill) => key == drill,
            None => !nested.contains(key),
        }) {
            self.render_turn_group(
                ui,
                theme,
                key,
                events,
                &latest_tool,
                &child_links,
                &attention,
                actions,
            );
            ui.add_space(32.0);
        }
        self.timeline_cache.groups = groups;
    }

    /// Consecutive same-kind tool calls fold into one card, as the reference
    /// session view does (`session-view/src/tools/files.rs`, `tools/codemode.rs`):
    /// file tools share a per-path card, identical repeats get a ×N badge.
    #[allow(clippy::too_many_arguments)]
    fn render_tool_runs(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        process: &[&EventDto],
        latest_tool: &HashMap<String, i64>,
        child_links: &HashMap<String, String>,
        attention: &HashSet<String>,
        actions: &mut Vec<UiAction>,
    ) {
        let mut run: Vec<&EventDto> = Vec::new();
        let mut run_kind = String::new();
        let mut run_repeat = String::new();
        for event in process {
            if !event.kind.starts_with("tool.") || plan::is_plan_tool(event) {
                self.flush_run(
                    ui,
                    theme,
                    &mut run,
                    &mut run_kind,
                    &mut run_repeat,
                    child_links,
                    attention,
                    actions,
                );
                self.render_event(ui, theme, event, child_links, attention, actions);
                continue;
            }
            if latest_tool.get(&tool_key(event)) != Some(&event.seq) {
                continue;
            }
            let name = tool_name(event);
            let repeat_key = format!(
                "{}|{}",
                name,
                event
                    .payload
                    .get("input")
                    .map(|value| value.to_string())
                    .unwrap_or_default()
            );
            if is_file_tool(&name) {
                if run_kind != "files" {
                    self.flush_run(
                        ui,
                        theme,
                        &mut run,
                        &mut run_kind,
                        &mut run_repeat,
                        child_links,
                        attention,
                        actions,
                    );
                    run_kind = "files".to_owned();
                }
                run.push(event);
            } else if run_kind == "repeat" && run_repeat == repeat_key {
                run.push(event);
            } else if run_kind.is_empty() || run_kind == "single" {
                if run_kind == "single" && run_repeat == repeat_key {
                    run_kind = "repeat".to_owned();
                    run.push(event);
                } else {
                    self.flush_run(
                        ui,
                        theme,
                        &mut run,
                        &mut run_kind,
                        &mut run_repeat,
                        child_links,
                        attention,
                        actions,
                    );
                    run_kind = "single".to_owned();
                    run_repeat = repeat_key;
                    run.push(event);
                }
            } else {
                self.flush_run(
                    ui,
                    theme,
                    &mut run,
                    &mut run_kind,
                    &mut run_repeat,
                    child_links,
                    attention,
                    actions,
                );
                run_kind = "single".to_owned();
                run_repeat = repeat_key;
                run.push(event);
            }
        }
        self.flush_run(
            ui,
            theme,
            &mut run,
            &mut run_kind,
            &mut run_repeat,
            child_links,
            attention,
            actions,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn flush_run(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        run: &mut Vec<&EventDto>,
        run_kind: &mut String,
        run_repeat: &mut String,
        child_links: &HashMap<String, String>,
        attention: &HashSet<String>,
        actions: &mut Vec<UiAction>,
    ) {
        if run.is_empty() {
            return;
        }
        if run_kind == "files" {
            self.render_file_run(ui, theme, run, actions);
        } else if run.len() > 1 && run_kind == "repeat" {
            let last = run[run.len() - 1];
            let summary = format!("{} ×{}", merged_tool_summary(&self.events, last), run.len());
            self.render_tool_card(
                ui,
                theme,
                last,
                summary.as_str(),
                child_links,
                attention,
                actions,
            );
        } else {
            for event in run.iter() {
                self.render_tool_card(ui, theme, event, "", child_links, attention, actions);
            }
        }
        run.clear();
        run_kind.clear();
        run_repeat.clear();
    }

    fn render_file_run(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        run: &[&EventDto],
        actions: &mut Vec<UiAction>,
    ) {
        let changes = self.file_changes.value().cloned().unwrap_or_default();
        let mut paths: Vec<(String, String)> = Vec::new();
        for event in run {
            let path = tool_path(event);
            let op = match tool_name(event).as_str() {
                "write" | "write_file" => "create",
                "delete_file" => "delete",
                _ => "update",
            };
            if let Some(existing) = paths.iter_mut().find(|(p, _)| p == &path) {
                existing.1 = op.to_owned();
            } else {
                paths.push((path, op.to_owned()));
            }
        }
        let title = t!("文件变更 · {} 个文件").replace("{}", &paths.len().to_string());
        egui::Frame::new()
            .fill(theme.palette.bg_group)
            .stroke(Stroke::new(1.0, theme.palette.border_subtle))
            .corner_radius(egui::CornerRadius::same(theme.radius.control))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    Icon::FileText.paint(
                        ui.painter(),
                        egui::Rect::from_min_size(ui.cursor().min, egui::Vec2::splat(13.0)),
                        theme.palette.label_tertiary,
                    );
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new(title)
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_secondary),
                    );
                });
                ui.add_space(4.0);
                for (path, op) in &paths {
                    let mut patches: Vec<String> = changes
                        .iter()
                        .filter(|change| &change.path == path && !change.diff.is_empty())
                        .map(|change| change.diff.clone())
                        .collect();
                    if patches.is_empty() {
                        for event in run {
                            if &tool_path(event) != path {
                                continue;
                            }
                            let output = payload_str(event, "output");
                            let detail = if output.is_empty() {
                                event
                                    .payload
                                    .get("input")
                                    .map(|value| {
                                        serde_json::to_string_pretty(value).unwrap_or_default()
                                    })
                                    .unwrap_or_default()
                            } else {
                                output
                            };
                            if !detail.trim().is_empty() {
                                patches.push(detail);
                            }
                        }
                    }
                    let joined = patches.join("\n");
                    let (add, del) = diff_counts(&joined);
                    let op_label = match op.as_str() {
                        "create" => t!("新建"),
                        "delete" => t!("删除"),
                        _ => t!("修改"),
                    };
                    let row_title = format!("{op_label} {path}  +{add} -{del}");
                    let row_id = format!("native-file-row-{}-{path}", tool_key(run[0]));
                    Collapse::new(row_id.as_str(), row_title.as_str())
                        .open(false)
                        .show(ui, |ui| {
                            if self.current_project().is_some()
                                && Button::new(t!("在文件面板中打开"))
                                    .icon(Icon::ExternalLink)
                                    .variant(ButtonVariant::Link)
                                    .size(ControlSize::Small)
                                    .show(ui)
                                    .clicked()
                            {
                                actions.push(UiAction::OpenFile { path: path.clone() });
                            }
                            if joined.trim().is_empty() {
                                ui.label(
                                    RichText::new(t!("没有可显示的 diff。"))
                                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                        .color(theme.palette.label_tertiary),
                                );
                                return;
                            }
                            let diff = GitDiffDto {
                                patch: joined.clone(),
                                ..Default::default()
                            };
                            render_patch(ui, theme, &diff);
                        });
                }
            });
        ui.add_space(8.0);
    }

    #[allow(clippy::too_many_arguments)]
    fn child_awaiting_label(&self, child: Option<&str>) -> &'static str {
        let Some(child) = child else {
            return "";
        };
        for event in &self.events {
            if event.turn_id.as_deref() != Some(child) {
                continue;
            }
            if event.kind == "permission.ask" && !self.approval_closed(event) {
                return t!("等待审批");
            }
            if event.kind == "ask_user.pending" && !self.ask_closed(event) {
                return t!("等待回答");
            }
        }
        t!("等待处理")
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tool_card(
        &self,
        ui: &mut egui::Ui,
        theme: &Theme,
        event: &EventDto,
        summary_override: &str,
        child_links: &HashMap<String, String>,
        attention: &HashSet<String>,
        actions: &mut Vec<UiAction>,
    ) {
        let raw_name = tool_name(event);
        let delegate_agent_id = if raw_name == "delegate_agent" {
            let from_input = event
                .payload
                .get("input")
                .and_then(|input| input.get("agent_id").or_else(|| input.get("agentId")))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if !from_input.is_empty() {
                from_input.to_owned()
            } else {
                let from_payload = payload_str(event, "agentId");
                if !from_payload.is_empty() {
                    from_payload
                } else {
                    payload_str(event, "description")
                        .split_once(':')
                        .map(|(agent, _)| agent.trim().to_owned())
                        .unwrap_or_default()
                }
            }
        } else {
            String::new()
        };
        let delegate_display_name = if raw_name == "delegate_agent" {
            self.agents
                .iter()
                .find(|agent| agent.id == delegate_agent_id)
                .map(|agent| agent.name.clone())
                .filter(|name| !name.is_empty())
                .unwrap_or(delegate_agent_id.clone())
        } else {
            String::new()
        };
        // Every collapsed tool row uses the same raw-name presentation.
        // Expert/question identity belongs to the expanded body only.
        let name = raw_name.clone();
        let status = tool_status(event);
        let summary = if !summary_override.is_empty() {
            summary_override.to_owned()
        } else {
            merged_tool_summary(&self.events, event)
        };
        let id = tool_view_id(event);
        let output = payload_str(event, "output");
        let error = payload_str(event, "error");
        let child = payload_str(event, "callId");
        let child_turn = child_links
            .get(&child)
            .or_else(|| child_links.get(&format!("seq:{}", event.seq)))
            .cloned();
        let awaiting = child_turn
            .as_deref()
            .is_some_and(|turn| attention.contains(turn));
        let mut card = ToolCard::new(&id, name.as_str())
            .status(status)
            .summary(summary.as_str());
        if status == ToolStatus::Cancelled {
            card = card.status_label(t!("已取消"));
        }

        // A read tool's target can be opened in the Files panel.
        let file_path = if is_read_tool(&name) && self.current_project().is_some() {
            tool_path(event)
        } else {
            String::new()
        };
        if raw_name != "delegate_agent" && !file_path.is_empty() {
            card = card.link(t!("查看文件"));
        }
        let result = card.show(ui, |ui| {
            if raw_name == "delegate_agent" {
                if let Some(turn) = child_turn.clone() {
                    let child_status = if awaiting {
                        self.child_awaiting_label(Some(turn.as_str()))
                    } else {
                        self.turns
                            .iter()
                            .find(|item| item.id == turn)
                            .map(|item| status_label(item.status.as_str()))
                            .unwrap_or("")
                    };
                    egui::Frame::new()
                        .fill(theme.palette.accent_surface)
                        .corner_radius(egui::CornerRadius::same(theme.radius.control))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                Icon::Users.paint(
                                    ui.painter(),
                                    egui::Rect::from_center_size(
                                        egui::pos2(
                                            ui.cursor().left() + 8.0,
                                            ui.cursor().center().y,
                                        ),
                                        egui::Vec2::splat(15.0),
                                    ),
                                    theme.palette.accent,
                                );
                                ui.add_space(16.0);
                                let expert = if delegate_display_name.is_empty() {
                                    t!("专家回合").to_owned()
                                } else {
                                    delegate_display_name.clone()
                                };
                                let meta = if child_status.is_empty() {
                                    format!("{expert} · {}", t!("专家回合"))
                                } else {
                                    format!("{expert} · {} · {child_status}", t!("专家回合"))
                                };
                                ui.label(
                                    RichText::new(meta)
                                        .font(theme.font_id(TextRole::Caption))
                                        .color(theme.palette.label_secondary),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if Button::new(t!("查看专家工作"))
                                        .icon(Icon::ArrowRight)
                                        .size(ControlSize::Small)
                                        .show(ui)
                                        .clicked()
                                    {
                                        actions.push(UiAction::Drill {
                                            turn_id: turn.clone(),
                                        });
                                    }
                                });
                            });
                        });
                    ui.add_space(6.0);
                }
            }
            let input = merged_tool_input(&self.events, event);
            if raw_name == "ask_user" {
                let call_id = tool_key(event);
                let outcome = self
                    .events
                    .iter()
                    .find(|other| {
                        other.kind == "ask_user.pending"
                            && (payload_str(other, "askId") == call_id
                                || payload_str(other, "callId") == call_id)
                    })
                    .map(|other| self.ask_outcome(other));
                render_ask_user_tool(
                    ui,
                    theme,
                    event,
                    input.as_ref(),
                    &output,
                    status,
                    outcome.as_ref(),
                );
            } else {
                if let Some(input) = input.as_ref() {
                    render_tool_input(ui, theme, input);
                }
                if !output.is_empty() {
                    tool_section_label(ui, theme, t!("输出"));
                    if raw_name == "delegate_agent" {
                        if let Some(summary) = clean_session_result(&output) {
                            let mut markdown = MarkdownView::new(summary).selectable(true);
                            markdown.show(ui);
                        } else {
                            render_tool_text_block(ui, theme, &output, false);
                        }
                    } else {
                        render_tool_text_block(ui, theme, &output, false);
                    }
                }
                if !error.is_empty() && status != ToolStatus::Cancelled {
                    tool_section_label(ui, theme, t!("错误"));
                    render_tool_text_block(ui, theme, &error, true);
                }
            }
        });
        if result.link_clicked {
            if let Some(turn) = child_turn {
                actions.push(UiAction::Drill { turn_id: turn });
            } else if !file_path.is_empty() {
                actions.push(UiAction::OpenFile { path: file_path });
            }
        }
        ui.add_space(8.0);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_turn_group(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        key: &str,
        events: &[EventDto],
        latest_tool: &HashMap<String, i64>,
        child_links: &HashMap<String, String>,
        attention: &HashSet<String>,
        actions: &mut Vec<UiAction>,
    ) {
        let process: Vec<&EventDto> = events
            .iter()
            .filter(|event| is_process_kind(&event.kind) && event.kind != "report")
            .collect();
        let mut process_drawn = false;
        let folded = self.process_fold.contains(key);
        let last_message_seq = events
            .iter()
            .rev()
            .find(|event| event.kind == "agent.message")
            .map(|event| event.seq);
        // Count the rows the process renderer will actually draw, not raw
        // pending/running/completed events. File runs and identical repeats
        // collapse into one card, matching render_tool_runs.
        let mut foldable = 0usize;
        for event in events {
            if event.kind == "permission.ask" && self.approval_closed(event) {
                foldable += 1;
            }
            if event.kind == "agent.message" && Some(event.seq) != last_message_seq {
                foldable += 1;
            }
        }
        let mut last_kind = "";
        let mut last_repeat = String::new();
        for event in &process {
            if !event.kind.starts_with("tool.") {
                foldable += 1;
                last_kind = "";
                continue;
            }
            if plan::is_plan_tool(event) {
                continue;
            }
            if latest_tool.get(&tool_key(event)) != Some(&event.seq) {
                continue;
            }
            let name = tool_name(event);
            if is_file_tool(&name) {
                if last_kind != "files" {
                    foldable += 1;
                    last_kind = "files";
                }
                continue;
            }
            let repeat_key = format!(
                "{}|{}",
                name,
                event
                    .payload
                    .get("input")
                    .map(|value| value.to_string())
                    .unwrap_or_default()
            );
            if (last_kind == "single" || last_kind == "repeat") && last_repeat == repeat_key {
                last_kind = "repeat";
            } else {
                foldable += 1;
                last_kind = "single";
                last_repeat = repeat_key;
            }
        }
        for event in events {
            if event.kind == "user.message" {
                self.render_event(ui, theme, event, child_links, attention, actions);
            }
        }
        if foldable > 0 {
            let label = if folded {
                t!("展开 {} 条事件").replace("{}", &foldable.to_string())
            } else {
                t!("折叠 {} 条事件").replace("{}", &foldable.to_string())
            };
            let (response, key_activate) = timeline_activity_row(
                ui,
                theme,
                if folded {
                    Icon::ChevronRight
                } else {
                    Icon::ChevronDown
                },
                label.as_str(),
                true,
                !folded,
                false,
            );
            if response.clicked() || key_activate {
                if folded {
                    self.process_fold.remove(key);
                } else {
                    self.process_fold.insert(key.to_owned());
                }
                // Release focus so the scroller does not keep jumping
                // back to the fold control (reference blurs on toggle).
                ui.memory_mut(|memory| memory.surrender_focus(ui.scope_id()));
            }
            ui.add_space(4.0);
        }
        for event in events {
            if event.kind == "user.message" {
                continue;
            }
            if folded
                && ((is_process_kind(&event.kind) && event.kind != "report")
                    || matches!(event.kind.as_str(), "permission.ask" | "ask_user.pending")
                    || (event.kind == "agent.message" && Some(event.seq) != last_message_seq))
            {
                continue;
            }
            if is_process_kind(&event.kind) && event.kind != "report" {
                if process_drawn {
                    continue;
                }
                process_drawn = true;
                self.render_tool_runs(
                    ui,
                    theme,
                    &process,
                    latest_tool,
                    child_links,
                    attention,
                    actions,
                );
                ui.add_space(16.0);
            } else {
                self.render_event(ui, theme, event, child_links, attention, actions);
            }
        }
        self.render_turn_footer(ui, theme, key, events, &process, latest_tool, actions);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_turn_footer(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        turn_id: &str,
        events: &[EventDto],
        process: &[&EventDto],
        latest_tool: &HashMap<String, i64>,
        actions: &mut Vec<UiAction>,
    ) {
        let turn = self.turns.iter().find(|turn| turn.id == turn_id).cloned();
        let status = turn.as_ref().map(|turn| turn.status.as_str()).unwrap_or("");
        if !matches!(
            status,
            "completed" | "done" | "failed" | "error" | "cancelled" | "canceled"
        ) {
            return;
        }
        let report = events
            .iter()
            .rev()
            .find(|event| event.kind == "agent.message")
            .map(|event| {
                strip_session_result(&unescape_newlines(
                    &payload_text(&event.payload).unwrap_or_default(),
                ))
            })
            .filter(|text| !text.trim().is_empty());
        let usage = usage_for_turn(self.session_usage.value(), &self.events, turn_id);
        let elapsed = duration_for_turn(&self.events, turn_id);
        let tool_ids: HashSet<String> = process
            .iter()
            .filter(|event| event.kind.starts_with("tool.") && !plan::is_plan_tool(event))
            .map(|event| tool_key(event))
            .collect();
        let failed = process
            .iter()
            .filter(|event| {
                event.kind.starts_with("tool.")
                    && latest_tool.get(&tool_key(event)) == Some(&event.seq)
                    && tool_status(event) == ToolStatus::Error
            })
            .count();

        let mut stats = Vec::new();
        if !tool_ids.is_empty() {
            stats.push(format!("{} {}", tool_ids.len(), t!("工具")));
        }
        if failed > 0 {
            stats.push(format!("{} {}", failed, t!("失败")));
        }
        if let Some(seconds) = elapsed {
            stats.push(format!("{} {}", t!("耗时"), duration(seconds)));
        }
        if usage.total_tokens > 0 {
            stats.push(format!(
                "{} {} tokens",
                t!("本轮"),
                crate::modules::format_compact(usage.total_tokens)
            ));
        }
        if let Some(hit) = cache_hit_percent_for_counts(
            usage.prompt_tokens,
            usage.cache_read_tokens,
            usage.cache_creation_tokens,
        ) {
            stats.push(format!("{} {}%", t!("缓存"), hit));
        }
        let mut detail = Vec::new();
        if usage.prompt_tokens > 0 || usage.completion_tokens > 0 {
            detail.push(format!(
                "{} {} · {} {}",
                t!("输入"),
                crate::modules::format_compact(usage.prompt_tokens),
                t!("输出"),
                crate::modules::format_compact(usage.completion_tokens)
            ));
        }
        if usage.cache_read_tokens > 0 {
            detail.push(format!(
                "{} {}",
                t!("缓存读取"),
                crate::modules::format_compact(usage.cache_read_tokens)
            ));
        }
        if usage.call_count > 0 {
            detail.push(format!("LLM {} {}", usage.call_count, t!("调用")));
        }
        if usage.max_prompt_tokens > 0 {
            detail.push(format!(
                "{} {}",
                t!("峰值输入"),
                crate::modules::format_compact(usage.max_prompt_tokens)
            ));
        }
        if !usage.model.is_empty() {
            detail.push(format!("{} {}", t!("模型"), usage.model));
        }

        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(report) = report {
                if Button::new(t!("复制"))
                    .icon(Icon::Copy)
                    .variant(ButtonVariant::Ghost)
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    self.ctx.copy_text(report);
                    self.toasts.success(&self.ctx, t!("已复制报告"));
                }
            }
            if Button::new(t!("日志"))
                .icon(Icon::Download)
                .variant(ButtonVariant::Ghost)
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                actions.push(UiAction::DownloadTurn {
                    turn_id: turn_id.to_owned(),
                });
            }
            if self.network
                && self.turns.iter().any(|t| {
                    t.id == turn_id
                        && !t.nested
                        && matches!(t.status.as_str(), "completed" | "failed" | "cancelled")
                })
                && Button::new(t!("分支会话"))
                    .icon(Icon::GitBranch)
                    .variant(ButtonVariant::Ghost)
                    .size(ControlSize::Small)
                    .enabled(!self.turn_busy)
                    .show(ui)
                    .clicked()
            {
                self.fork_turn(turn_id.to_owned(), None);
            }
            let resumable = self
                .latest_root_turn()
                .is_some_and(|latest| latest.id == turn_id)
                && matches!(status, "failed" | "error" | "cancelled" | "canceled");
            if resumable
                && Button::new(t!("重试"))
                    .icon(Icon::Play)
                    .size(ControlSize::Small)
                    .enabled(!self.turn_busy)
                    .show(ui)
                    .clicked()
            {
                self.resume_turn(turn_id.to_owned());
            }
            if !stats.is_empty() {
                ui.add_space(8.0);
                let response = ui.label(
                    RichText::new(stats.join(" · "))
                        .font(theme.font_id(TextRole::Caption))
                        .color(theme.palette.label_tertiary),
                );
                if !detail.is_empty() {
                    response.on_hover_text(detail.join("\n"));
                }
            }
        });
        let changes = turn_file_changes(
            &self.file_changes.value().cloned().unwrap_or_default(),
            turn_id,
        );
        if !changes.is_empty() {
            self.render_turn_file_changes(ui, theme, turn_id, &changes, actions);
        }
    }

    /// Turn-end changed-files list, the desktop counterpart of the IM channel
    /// final report: every path this turn touched, one click to open it.
    fn render_turn_file_changes(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        turn_id: &str,
        changes: &[FileChangeDto],
        actions: &mut Vec<UiAction>,
    ) {
        let title = t!("文件变更 · {} 个文件").replace("{}", &changes.len().to_string());
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(theme.palette.bg_group)
            .stroke(Stroke::new(1.0, theme.palette.border_subtle))
            .corner_radius(egui::CornerRadius::same(theme.radius.control))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    Icon::FileText.paint(
                        ui.painter(),
                        egui::Rect::from_min_size(ui.cursor().min, egui::Vec2::splat(13.0)),
                        theme.palette.label_tertiary,
                    );
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new(title)
                            .font(theme.font_id(TextRole::Caption))
                            .color(theme.palette.label_secondary),
                    );
                });
                ui.add_space(4.0);
                for change in changes.iter().take(8) {
                    if change.op == "delete" {
                        // A deleted file has nothing to open; its recorded diff
                        // stays available behind a fold.
                        let row_title = format!("{} {}", t!("删除"), change.path);
                        let row_id = format!("native-turn-file-{}-{}", turn_id, change.path);
                        Collapse::new(row_id.as_str(), row_title.as_str())
                            .open(false)
                            .show(ui, |ui| {
                                if change.diff.trim().is_empty() {
                                    ui.label(
                                        RichText::new(t!("文件已删除"))
                                            .font(theme.font_id(TextRole::Caption))
                                            .color(theme.palette.label_tertiary),
                                    );
                                    return;
                                }
                                let diff = GitDiffDto {
                                    patch: change.diff.clone(),
                                    ..Default::default()
                                };
                                render_patch(ui, theme, &diff);
                            });
                        ui.add_space(2.0);
                        continue;
                    }
                    let (op_label, tone) = match change.op.as_str() {
                        "create" => (t!("新建"), Tone::Success),
                        _ => (t!("修改"), Tone::Warning),
                    };
                    let response = ListRow::new(change.path.as_str())
                        .icon(DocumentKind::from_path(&change.path).icon())
                        .badge(op_label, tone)
                        .show(ui);
                    let (add, del) = diff_counts(&change.diff);
                    let hover = if add + del > 0 {
                        format!("{} · +{add} -{del}", change.tool)
                    } else if change.bytes > 0 {
                        format!("{} · {} B", change.tool, change.bytes)
                    } else {
                        change.tool.clone()
                    };
                    let response = response.on_hover_text(hover);
                    if response.clicked() {
                        actions.push(UiAction::OpenFile {
                            path: change.path.clone(),
                        });
                    }
                    ui.add_space(2.0);
                }
                if changes.len() > 8
                    && Button::new(t!("查看全部文件变更"))
                        .variant(ButtonVariant::Link)
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                {
                    self.open_right_tab(TAB_INSPECTOR);
                }
            });
    }
    fn system_event_row(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        event: &EventDto,
        icon: Icon,
        label: &str,
    ) -> bool {
        let mut open = self.system_event_open.contains(&event.seq);
        let (response, key_activate) =
            timeline_activity_row(ui, theme, icon, label, true, open, false);
        let response = response.on_hover_text(if open {
            t!("收起详情")
        } else {
            t!("展开详情")
        });
        if response.clicked() || key_activate {
            open = !open;
            if open {
                self.system_event_open.insert(event.seq);
            } else {
                self.system_event_open.remove(&event.seq);
            }
            ui.memory_mut(|memory| memory.surrender_focus(ui.scope_id()));
        }
        open
    }

    fn render_event(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        event: &EventDto,
        _child_links: &HashMap<String, String>,
        _attention: &HashSet<String>,
        _actions: &mut Vec<UiAction>,
    ) {
        let kind = event.kind.as_str();
        let text = strip_session_result(&unescape_newlines(
            &payload_text(&event.payload).unwrap_or_default(),
        ));
        match kind {
            "user.message" => {
                let content = if text.is_empty() {
                    t!("（空消息）")
                } else {
                    text.as_str()
                };
                let branch_turn = event.turn_id.clone().filter(|id| {
                    !event.cursor.is_empty()
                        && self.turns.iter().any(|turn| !turn.nested && turn.id == *id)
                });
                let mut branch_from_message = false;
                let time = short_time(event.created_at.as_deref());
                let bubble = MessageBubble::new(MessageRole::User)
                    .author(t!("你"))
                    .time(time.as_str());
                if let Some(turn) = branch_turn.as_ref() {
                    let turn = turn.clone();
                    let cursor = event.cursor.clone();
                    let busy = self.turn_busy;
                    bubble.text_with_side(
                        ui,
                        content,
                        |ui| {
                            MenuButton::new(t!("消息操作"))
                                .icon_only(true)
                                .enabled(!busy)
                                .show(ui, |ui| {
                                    if menu_item(
                                        ui,
                                        t!("从此消息分支"),
                                        Some(Icon::GitBranch),
                                        None,
                                        !busy,
                                    )
                                    .clicked()
                                    {
                                        branch_from_message = true;
                                    }
                                });
                        },
                        true,
                    );
                    if branch_from_message {
                        self.fork_turn(turn, Some(cursor));
                    }
                } else {
                    bubble.text(ui, content);
                }
                ui.add_space(32.0);
            }
            "agent.message" => {
                if text.trim().is_empty() {
                    return;
                }
                // Web's AgentMessageBlock is the plain Markdown body. Actions
                // and metrics live in the normal-flow footer after the turn.
                MessageBubble::new(MessageRole::Agent).show(ui, |ui| {
                    let mut markdown = MarkdownView::new(text.clone()).selectable(true);
                    markdown.show(ui);
                });
                ui.add_space(16.0);
            }
            kind if kind.starts_with("tool.") => {
                let name = tool_name(event);
                let status = tool_status(event);
                let summary = merged_tool_summary(&self.events, event);
                let id = tool_view_id(event);
                let output = payload_str(event, "output");
                let error = payload_str(event, "error");
                let mut card = ToolCard::new(&id, name.as_str())
                    .status(status)
                    .summary(summary.as_str());
                if status == ToolStatus::Cancelled {
                    card = card.status_label(t!("已取消"));
                }
                card.show(ui, |ui| {
                    let input = merged_tool_input(&self.events, event);
                    if name == "ask_user" {
                        let call_id = tool_key(event);
                        let outcome = self
                            .events
                            .iter()
                            .find(|other| {
                                other.kind == "ask_user.pending"
                                    && (payload_str(other, "askId") == call_id
                                        || payload_str(other, "callId") == call_id)
                            })
                            .map(|other| self.ask_outcome(other));
                        render_ask_user_tool(
                            ui,
                            theme,
                            event,
                            input.as_ref(),
                            &output,
                            status,
                            outcome.as_ref(),
                        );
                    } else {
                        if let Some(input) = input.as_ref() {
                            render_tool_input(ui, theme, input);
                        }
                        if !output.is_empty() {
                            tool_section_label(ui, theme, t!("输出"));
                            render_tool_text_block(ui, theme, &output, false);
                        }
                        if !error.is_empty() && status != ToolStatus::Cancelled {
                            tool_section_label(ui, theme, t!("错误"));
                            render_tool_text_block(ui, theme, &error, true);
                        }
                    }
                });
                ui.add_space(2.0);
            }
            "report" => {
                let report_summary = payload_str(event, "summary");
                let duplicated = self.events.iter().any(|other| {
                    other.kind == "agent.message"
                        && payload_text(&other.payload)
                            .map(|text| text.trim() == report_summary.trim())
                            .unwrap_or(false)
                });
                // The backend copies final assistant text into report.summary.
                // When so, the whole report row would duplicate the answer and
                // leave an orphan meta strip; skip it entirely.
                if duplicated && !report_summary.trim().is_empty() {
                    return;
                }
                let status = payload_str(event, "status");
                let steps = event
                    .payload
                    .get("stepsUsed")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                let confidence = event
                    .payload
                    .get("confidence")
                    .and_then(serde_json::Value::as_f64);
                let (label, tone) = match status.as_str() {
                    "done" | "completed" => (t!("已完成"), Tone::Success),
                    "failed" => (t!("失败"), Tone::Danger),
                    "blocked" => (t!("受阻"), Tone::Warning),
                    "" => (t!("未知"), Tone::Neutral),
                    other => (other, Tone::Neutral),
                };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    StatusDot::new(tone).size(6.0).halo(false).show(ui);
                    ui.label(
                        RichText::new(label)
                            .font(theme.font_id(TextRole::Caption))
                            .color(theme.palette.label_secondary),
                    );
                    if let Some(confidence) = confidence {
                        ui.label(
                            RichText::new(format!("{} {:.2}", t!("置信度"), confidence))
                                .font(theme.font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                        );
                    }
                    if steps > 0 {
                        ui.label(
                            RichText::new(format!("{} {}", steps, t!("步")))
                                .font(theme.font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                        );
                    }
                });
                ui.add_space(4.0);
                if !report_summary.is_empty() {
                    let report_id = format!("native-report-{}", event.seq);
                    Collapse::new(report_id.as_str(), t!("报告摘要"))
                        .open(false)
                        .show(ui, |ui| {
                            let mut markdown = MarkdownView::new(report_summary).selectable(true);
                            markdown.show(ui);
                        });
                }
                ui.add_space(8.0);
            }
            "error" => {
                Notice::danger(t!("错误"))
                    .body(if text.is_empty() {
                        t!("发生错误")
                    } else {
                        text.as_str()
                    })
                    .show(ui);
                ui.add_space(8.0);
            }
            "permission.ask" => {
                let id = payload_str(event, "approvalId");
                let tool = payload_str(event, "tool");
                let description = payload_str(event, "description");
                let outcome = self.approval_outcome(event);
                if outcome == RequestOutcome::Waiting {
                    return;
                }
                request_row(
                    ui,
                    id.as_str(),
                    RequestKind::Permission,
                    tool.as_str(),
                    description.as_str(),
                    &outcome,
                );
                ui.add_space(2.0);
            }
            // The blocking question lives only in the Composer decision dock.
            // Once settled, the ordinary ask_user tool owns its folded row and
            // personalized expanded question/answer details.
            "ask_user.pending" => {}
            // Delegation is represented by the delegate_agent tool card plus
            // the persistent child link; the raw lifecycle events add no row.
            "delegate.started" | "delegate.completed" => {}
            "agent.thinking" => {
                let open = self.thinking_open.contains(&event.seq);
                let preview = text
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .map(|line| crate::modules::truncate(line.trim(), 72))
                    .unwrap_or_default();
                let label = if preview.is_empty() {
                    t!("思考").to_owned()
                } else {
                    preview
                };
                let (response, key_activate) =
                    timeline_activity_row(ui, theme, Icon::Sparkles, &label, true, open, false);
                let response = response.on_hover_text(if open {
                    t!("收起思考")
                } else {
                    t!("展开思考")
                });
                if response.clicked() || key_activate {
                    if open {
                        self.thinking_open.remove(&event.seq);
                    } else {
                        self.thinking_open.insert(event.seq);
                    }
                    ui.memory_mut(|memory| memory.surrender_focus(ui.scope_id()));
                }
                if open && !text.trim().is_empty() {
                    let mut markdown = MarkdownView::new(text.clone()).selectable(true);
                    markdown.show(ui);
                }
                ui.add_space(6.0);
            }
            "capability.activated" => {
                timeline_activity_row(ui, theme, Icon::Star, &tool_name(event), false, false, true);
                ui.add_space(2.0);
            }
            "context.trimmed" => {
                let open =
                    self.system_event_row(ui, theme, event, Icon::List, &context_trim_label(event));
                if open {
                    system_event_metrics(ui, theme, event, false);
                }
                ui.add_space(6.0);
            }
            "context.compacted" => {
                let open = self.system_event_row(
                    ui,
                    theme,
                    event,
                    Icon::FileText,
                    &context_compaction_label(event),
                );
                if open {
                    system_event_metrics(ui, theme, event, true);
                    let detail = payload_str(event, "summary");
                    if !detail.trim().is_empty() {
                        tool_section_label(ui, theme, t!("摘要"));
                        let mut markdown = MarkdownView::new(detail).selectable(true);
                        markdown.show(ui);
                    }
                }
                ui.add_space(6.0);
            }
            "model.switched" => {
                let from = payload_str(event, "fromModel");
                let to = payload_str(event, "toModel");
                let label = format!("{} · {} → {}", t!("模型已切换"), from, to);
                let (response, _) =
                    timeline_activity_row(ui, theme, Icon::ArrowRight, &label, false, false, false);
                response.on_hover_text(label);
                let effective = match payload_str(event, "effectiveAt").as_str() {
                    "next_turn" => t!("下一轮生效"),
                    "current_retry" => t!("本轮重试生效"),
                    _ => "",
                };
                if !effective.is_empty() {
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        ui.label(
                            RichText::new(effective)
                                .font(theme.font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                        );
                    });
                }
                ui.add_space(12.0);
            }
            _ => {
                if !text.trim().is_empty() {
                    MessageBubble::new(MessageRole::System).show(ui, |ui| {
                        ui.label(
                            RichText::new(text.as_str())
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                .color(theme.palette.label_secondary),
                        );
                    });
                    ui.add_space(8.0);
                }
            }
        }
    }

    pub fn current_module(&self) -> Module {
        self.module
    }

    pub fn open_module(&mut self, module: Module) {
        if module != Module::Sessions {
            self.right_maximized = false;
        }
        self.module = module;
        if module == Module::Settings && !self.settings_loaded {
            self.load_settings();
        }
    }

    fn module_view(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                let workbench_project = self
                    .current_project()
                    .or_else(|| self.projects.first().map(|project| project.id.clone()));
                let mut ctx = ModuleCtx {
                    api: &self.api,
                    ctx: &self.ctx,
                    theme,
                    network: self.network,
                    toasts: &mut self.toasts,
                };
                // ⌘S saves the active module, matching its page-level Save action.
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
                    self.modules.save_active(self.module, &mut ctx);
                }
                let back = match self.module {
                    Module::Workers => self.modules.agents.ui(ui, &mut ctx),
                    Module::Knowledge => self.modules.knowledge.ui(ui, &mut ctx),
                    Module::Skills => self.modules.skills.ui(ui, &mut ctx),
                    Module::Plugins => {
                        let back = self.modules.plugins.ui(ui, &mut ctx);
                        if self.modules.plugins.take_connectors_dirty() {
                            self.modules.mcp.invalidate();
                        }
                        back
                    }
                    Module::Workbench => self.modules.workbench.ui(ui, &mut ctx, workbench_project),
                    Module::Mcp => {
                        let back = self.modules.mcp.ui(ui, &mut ctx);
                        if let Some(focus) = self.modules.mcp.take_plugin_market_request() {
                            self.modules.plugins.focus_market(focus.as_deref());
                            self.open_module(Module::Plugins);
                        }
                        back
                    }
                    Module::Automations => self.modules.automations.ui(ui, &mut ctx),
                    Module::Usage => {
                        let back = self.modules.usage.ui(ui, &mut ctx);
                        if let Some(session) = self.modules.usage.session_request.take() {
                            self.select_session(session);
                            self.open_module(Module::Sessions);
                        }
                        back
                    }
                    _ => false,
                };
                if back {
                    self.module = Module::Sessions;
                }
                for request in self.modules.workbench.take_composer_requests() {
                    self.insert_workbench_message(request);
                }
            });
        });
    }

    fn settings_view(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        if !self.settings_loaded && !self.settings_loading && !self.network {
            self.model_providers = demo_model_providers();
            self.settings_loaded = true;
        }
        if !self.settings_loaded && !self.settings_loading {
            self.load_settings();
        }
        let mut tab = self.settings_tab;
        let current = tab;
        let mut back = false;
        let mut refresh = false;
        crate::modules::page_shell_split(
            ui,
            theme,
            Icon::Sliders,
            t!("设置"),
            |ui| {
                if crate::widgets::page_action(t!("刷新")).show(ui).clicked() {
                    refresh = true;
                }
                if crate::widgets::page_back(t!("返回会话")).show(ui).clicked() {
                    back = true;
                }
            },
            |ui| {
                crate::modules::split_page(
                    ui,
                    "native-settings-split",
                    |ui| {
                        type NavGroup<'a> = (&'a str, &'a [(usize, Icon, &'a str)]);
                        let groups: [NavGroup<'_>; 4] = [
                            (
                                t!("模型"),
                                &[
                                    (0, Icon::Sliders, t!("提供商")),
                                    (2, Icon::Search, t!("搜索")),
                                ],
                            ),
                            (
                                t!("运行时"),
                                &[
                                    (3, Icon::Sliders, t!("运行时")),
                                    (9, Icon::Grid, t!("市场")),
                                ],
                            ),
                            (
                                t!("渠道"),
                                &[
                                    (4, Icon::Terminal, t!("微信")),
                                    (5, Icon::Terminal, t!("飞书")),
                                    (6, Icon::Terminal, t!("企业微信")),
                                    (7, Icon::Terminal, t!("QQ")),
                                    (8, Icon::Terminal, "Hub"),
                                ],
                            ),
                            (
                                t!("通用"),
                                &[
                                    (10, Icon::Palette, t!("外观")),
                                    (11, Icon::Info, t!("关于")),
                                ],
                            ),
                        ];
                        for (label, items) in groups {
                            crate::modules::group_label(ui, theme, label);
                            for (index, icon, label) in items {
                                if crate::modules::nav_row(ui, theme, tab == *index, *icon, label)
                                    .clicked()
                                {
                                    tab = *index;
                                }
                            }
                        }
                    },
                    |ui| {
                        ScrollArea::vertical()
                            .id_salt("native-settings-content")
                            .auto_shrink([false, false])
                            .show(ui, |ui| match current {
                                0 => self.settings_providers(ui, theme),
                                2 => self.settings_search(ui, theme),
                                3 => self.settings_runtime(ui, theme),
                                4 => self.settings_channel(ui, theme, "weixin", t!("微信")),
                                5 => self.settings_channel(ui, theme, "feishu", t!("飞书")),
                                6 => self.settings_channel(ui, theme, "wecom", t!("企业微信")),
                                7 => self.settings_channel(ui, theme, "qq", t!("QQ")),
                                8 => self.settings_channel(ui, theme, "hub", "Hub"),
                                9 => self.settings_market(ui, theme),
                                10 => self.settings_general(ui, theme),
                                _ => self.settings_about(ui, theme),
                            });
                    },
                );
            },
        );
        self.settings_tab = tab;
        if refresh {
            self.model_providers.clear();
            self.settings_loaded = false;
            self.search_cfg.reset();
            self.search_form = crate::api::SearchConfigDto::default();
            self.search_existing_key.clear();
            self.app_cfg.reset();
            self.runtime_json = serde_json::Value::Null;
            self.runtime_loaded = false;
            self.runtime_status.reset();
            self.runtime_custom_image = false;
            self.channels_module.reset();
            self.market_module.reset();
            self.search_saving = false;
            self.runtime_saving = false;
            self.load_settings();
        }
        if back {
            self.module = Module::Sessions;
        }
    }
    fn settings_about(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        crate::modules::pane_title(ui, theme, t!("关于"));
        crate::modules::section(ui, theme, t!("连接"), "", |ui| {
            crate::modules::info_row(ui, theme, t!("后端"), self.api.base());
            ui.add_space(8.0);
            crate::modules::info_row(
                ui,
                theme,
                t!("连接"),
                if !self.network {
                    t!("演示数据")
                } else if self.stream_alive {
                    t!("SSE 已连接")
                } else {
                    t!("未连接")
                },
            );
            ui.add_space(8.0);
            crate::modules::info_row(ui, theme, t!("版本"), crate::updater::APP_VERSION);
            ui.add_space(8.0);
            crate::modules::info_row(ui, theme, t!("会话"), &self.sessions.len().to_string());
            ui.add_space(8.0);
            crate::modules::info_row(ui, theme, t!("项目"), &self.projects.len().to_string());
            ui.add_space(8.0);
            crate::modules::info_row(ui, theme, t!("模型"), &self.models.len().to_string());
        });
        ui.add_space(12.0);

        let state = self.update.clone();
        let mut check = false;
        let mut install: Option<crate::updater::Update> = None;
        crate::modules::section(ui, theme, t!("自动更新"), "", |ui| {
            let caption = |ui: &mut egui::Ui, text: &str, color: egui::Color32| {
                ui.label(
                    RichText::new(text)
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .color(color),
                );
            };
            match &state {
                crate::updater::State::Idle => caption(
                    ui,
                    t!("与发布清单比对，升级包使用 minisign 校验。"),
                    theme.palette.label_tertiary,
                ),
                crate::updater::State::Checking => {
                    caption(ui, t!("正在检查更新…"), theme.palette.label_secondary)
                }
                crate::updater::State::Downloading => {
                    caption(ui, t!("正在下载更新…"), theme.palette.label_secondary)
                }
                crate::updater::State::Installing => caption(
                    ui,
                    t!("正在安装更新，应用即将重启…"),
                    theme.palette.label_secondary,
                ),
                crate::updater::State::UpToDate => {
                    caption(ui, t!("已是最新版本"), theme.palette.label_secondary)
                }
                crate::updater::State::Failed(error) => {
                    caption(ui, t!("更新失败"), theme.palette.danger);
                    caption(ui, error, theme.palette.label_tertiary);
                }
                crate::updater::State::Available(update) => {
                    caption(
                        ui,
                        &format!("{} {}", t!("发现新版本"), update.version),
                        theme.palette.label_secondary,
                    );
                    let notes = update.notes.trim();
                    if !notes.is_empty() {
                        ui.add_space(6.0);
                        caption(ui, notes, theme.palette.label_tertiary);
                    }
                }
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| match &state {
                crate::updater::State::Available(update) => {
                    if Button::primary(t!("下载并安装")).show(ui).clicked() {
                        install = Some(update.clone());
                    }
                }
                crate::updater::State::Checking
                | crate::updater::State::Downloading
                | crate::updater::State::Installing => {
                    ui.add_enabled(false, egui::Label::new(RichText::new(t!("检查更新"))));
                }
                _ => {
                    if Button::new(t!("检查更新")).show(ui).clicked() {
                        check = true;
                    }
                }
            });
        });
        ui.add_space(12.0);
        ui.label(
            RichText::new(t!("原生壳复用现有 /api/v1；引擎未改动。"))
                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                .color(theme.palette.label_tertiary),
        );

        if check {
            self.check_updates();
        }
        if let Some(update) = install {
            self.install_update(update);
        }
    }

    fn settings_search(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let mut save =
            ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
        let save_busy =
            self.search_saving || (self.network && self.search_form.provider.is_empty());
        crate::modules::pane_title_action(ui, theme, t!("联网搜索"), |ui| {
            if Button::primary(t!("保存"))
                .enabled(!save_busy)
                .loading(self.search_saving)
                .show(ui)
                .clicked()
            {
                save = true;
            }
        });
        if self.network {
            let api = self.api.clone();
            let ctx = self.ctx.clone();
            self.search_cfg.ensure(&ctx, move || api.search_config());
            if let Some(error) = self.search_cfg.error().cloned() {
                Notice::danger(t!("读取搜索配置失败"))
                    .body(error.as_str())
                    .show(ui);
                ui.add_space(12.0);
            }
            if self.search_form.provider.is_empty() {
                if let Some(cfg) = self.search_cfg.value().cloned() {
                    self.search_existing_key = cfg.api_key.clone();
                    self.search_form = cfg;
                    self.search_form.api_key.clear();
                }
            }
        } else if self.search_form.provider.is_empty() {
            self.search_form = crate::api::SearchConfigDto {
                provider: "duckduckgo".to_owned(),
                timeout_ms: 15_000,
                max_results: 8,
                html_fallback: Some(true),
                ..Default::default()
            };
        }
        crate::modules::section(ui, theme, t!("搜索服务"), "", |ui| {
            let options: Vec<(String, &str)> = SEARCH_PROVIDERS
                .iter()
                .map(|meta| (meta.value.to_owned(), meta.label))
                .collect();
            crate::modules::setting_row(ui, theme, t!("搜索提供商"), "", |ui| {
                Select::new(
                    "native-search-provider",
                    &mut self.search_form.provider,
                    &options,
                )
                .width(ui.available_width())
                .show(ui)
            });
            let meta = search_provider_meta(&self.search_form.provider);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(crate::i18n::tr(meta.hint))
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .color(theme.palette.label_tertiary),
                );
                if let Some(url) = meta.docs {
                    ui.hyperlink_to(
                        if meta.needs_base {
                            t!("查看文档")
                        } else {
                            t!("获取 API Key")
                        },
                        url,
                    );
                }
            });
            if meta.needs_key {
                ui.add_space(12.0);
                crate::modules::setting_row(ui, theme, t!("API Key"), "", |ui| {
                    let placeholder = if self.search_existing_key.is_empty() {
                        t!("此提供商必填")
                    } else {
                        t!("留空则保留原密钥")
                    };
                    TextInput::new(&mut self.search_form.api_key)
                        .password(true)
                        .accessible_name("API Key")
                        .placeholder(placeholder)
                        .show(ui);
                });
            }
            if meta.needs_base {
                ui.add_space(12.0);
                crate::modules::setting_row(
                    ui,
                    theme,
                    "Base URL",
                    t!("必填 — 你的 SearXNG 实例地址"),
                    |ui| {
                        TextInput::new(&mut self.search_form.base_url)
                            .accessible_name("Base URL")
                            .placeholder("https://searxng.example.com")
                            .show(ui)
                    },
                );
            }
            ui.add_space(12.0);
            Collapse::new("native-search-advanced", t!("高级选项")).show(ui, |ui| {
                if meta.optional_base {
                    crate::modules::setting_row(
                        ui,
                        theme,
                        t!("Base URL（可选）"),
                        t!("留空使用默认站点。"),
                        |ui| {
                            TextInput::new(&mut self.search_form.base_url)
                                .accessible_name(t!("Base URL（可选）"))
                                .placeholder("https://html.duckduckgo.com/html")
                                .show(ui)
                        },
                    );
                    ui.add_space(12.0);
                }
                crate::modules::setting_row(ui, theme, t!("HTTP 代理"), "", |ui| {
                    TextInput::new(&mut self.search_form.proxy)
                        .accessible_name(t!("HTTP 代理"))
                        .placeholder("http://127.0.0.1:7890")
                        .show(ui)
                });
                ui.add_space(12.0);
                crate::modules::setting_row(ui, theme, "User-Agent", "", |ui| {
                    TextInput::new(&mut self.search_form.user_agent)
                        .accessible_name("User-Agent")
                        .placeholder(t!("留空则使用默认 Chrome UA"))
                        .show(ui)
                });
                ui.add_space(12.0);
                crate::modules::setting_row(ui, theme, t!("超时"), "", |ui| {
                    let mut timeout = self.search_form.timeout_ms.clamp(1000, 60000) as f32;
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 90.0).max(80.0);
                        if Slider::new(&mut timeout)
                            .range(1000.0, 60000.0)
                            .step(1000.0)
                            .show_value(false)
                            .width(width)
                            .show(ui)
                            .changed()
                        {
                            self.search_form.timeout_ms = timeout as i64;
                        }
                        ui.label(
                            RichText::new(format!("{}ms", self.search_form.timeout_ms))
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::MonoSmall))
                                .color(theme.palette.label_secondary),
                        );
                    });
                });
                ui.add_space(12.0);
                crate::modules::setting_row(ui, theme, t!("最大结果数"), "", |ui| {
                    let mut max = self.search_form.max_results.clamp(1, 10) as f32;
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 60.0).max(80.0);
                        if Slider::new(&mut max)
                            .range(1.0, 10.0)
                            .step(1.0)
                            .show_value(false)
                            .width(width)
                            .show(ui)
                            .changed()
                        {
                            self.search_form.max_results = max as i64;
                        }
                        ui.label(
                            RichText::new(self.search_form.max_results.to_string())
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::MonoSmall))
                                .color(theme.palette.label_secondary),
                        );
                    });
                });
                ui.add_space(8.0);
                let mut html_fallback = self.search_form.html_fallback.unwrap_or(true);
                crate::modules::setting_toggle(
                    ui,
                    theme,
                    t!("HTML 回退"),
                    t!("当 API 提供商失败或无结果时，回退到 DuckDuckGo/Bing HTML 搜索。"),
                    &mut html_fallback,
                );
                self.search_form.html_fallback = Some(html_fallback);
            });
        });
        if save && !self.search_saving {
            let meta = search_provider_meta(&self.search_form.provider);
            let effective_key = if self.search_form.api_key.trim().is_empty() {
                self.search_existing_key.clone()
            } else {
                self.search_form.api_key.trim().to_owned()
            };
            if self.search_form.provider.is_empty() {
                self.toasts.warning(&self.ctx, t!("请选择搜索提供商"));
            } else if meta.needs_key && effective_key.is_empty() {
                self.toasts.warning(&self.ctx, t!("此提供商需要 API Key"));
            } else if meta.needs_base && self.search_form.base_url.trim().is_empty() {
                self.toasts
                    .warning(&self.ctx, t!("请填写 SearXNG 实例地址"));
            } else {
                let mut body = self.search_form.clone();
                body.api_key = effective_key.clone();
                body.timeout_ms = body.timeout_ms.clamp(1000, 60000);
                body.max_results = body.max_results.clamp(1, 10);
                if self.network {
                    let api = self.api.clone();
                    let tx = self.tx.clone();
                    let ctx = self.ctx.clone();
                    self.search_saving = true;
                    let payload = serde_json::to_value(&body).unwrap_or_default();
                    std::thread::spawn(move || {
                        let message = Loaded::SearchSaveDone {
                            result: api.put_search_config(payload),
                            saved_key: effective_key,
                        };
                        let _ = tx.send(message);
                        ctx.request_repaint();
                    });
                } else {
                    self.search_existing_key = effective_key;
                    self.search_form.api_key.clear();
                    self.toasts.success(&self.ctx, t!("已保存搜索配置"));
                }
            }
        }
    }

    fn settings_runtime(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let mut save =
            ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
        let save_busy = self.runtime_saving || (self.network && !self.runtime_loaded);
        crate::modules::pane_title_action(ui, theme, t!("运行时"), |ui| {
            if Button::primary(t!("保存"))
                .enabled(!save_busy)
                .loading(self.runtime_saving)
                .show(ui)
                .clicked()
            {
                save = true;
            }
        });
        if self.network {
            let api = self.api.clone();
            let ctx = self.ctx.clone();
            self.app_cfg.ensure(&ctx, move || api.app_config());
            if let Some(error) = self.app_cfg.error().cloned() {
                Notice::danger(t!("读取运行时配置失败"))
                    .body(error.as_str())
                    .show(ui);
                ui.add_space(12.0);
            }
            if !self.runtime_loaded {
                if let Some(cfg) = self.app_cfg.value() {
                    self.runtime_json = cfg
                        .get("runtime")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({}));
                    self.runtime_loaded = true;
                }
            }
            let api = self.api.clone();
            self.runtime_status.ensure(&ctx, move || {
                let mut map = serde_json::Map::new();
                for (key, path) in [
                    ("sandbox", "/sandbox/status"),
                    ("environment", "/environment/status"),
                    ("browser", "/browser/status"),
                    ("computer", "/computer/status"),
                ] {
                    let value = match api.get_json::<serde_json::Value>(path) {
                        Ok(value) => value,
                        Err(error) => serde_json::json!({"error":error}),
                    };
                    map.insert(key.to_owned(), value);
                }
                Ok(serde_json::Value::Object(map))
            });
        } else if !self.runtime_loaded {
            self.runtime_json = demo_runtime();
            self.runtime_loaded = true;
            self.runtime_status.set(demo_runtime_status());
        }
        if !self.runtime_loaded {
            for _ in 0..5 {
                Skeleton::new(ui.available_width(), 14.0).show(ui);
                ui.add_space(8.0);
            }
            return;
        }
        let mut runtime = self.runtime_json.clone();
        let status = self.runtime_status.value().cloned().unwrap_or_default();
        let mut download_tar: Option<(String, String)> = None;

        crate::modules::section(
            ui,
            theme,
            t!("Turn 循环"),
            t!("控制每次 Turn 的最大步骤、LLM 失败上限和死循环阈值。"),
            |ui| {
                runtime_slider_row(
                    ui,
                    theme,
                    t!("死循环阈值"),
                    "turn.doomLoopThreshold",
                    &mut runtime,
                    1.0,
                    50.0,
                    1.0,
                    "",
                );
                ui.add_space(12.0);
                runtime_slider_row(
                    ui,
                    theme,
                    t!("默认最大步数"),
                    "turn.maxStepsDefault",
                    &mut runtime,
                    5.0,
                    500.0,
                    1.0,
                    "",
                );
                ui.add_space(12.0);
                runtime_slider_row(
                    ui,
                    theme,
                    t!("连续 LLM 失败上限"),
                    "turn.maxLLMFailures",
                    &mut runtime,
                    1.0,
                    20.0,
                    1.0,
                    "",
                );
                ui.add_space(12.0);
                runtime_slider_row(
                    ui,
                    theme,
                    t!("Turn 内单次 LLM 调用超时"),
                    "turn.llmHttpTimeoutSec",
                    &mut runtime,
                    60.0,
                    1800.0,
                    30.0,
                    "s",
                );
            },
        );
        ui.add_space(12.0);
        crate::modules::section(
            ui,
            theme,
            t!("团队协作"),
            t!("控制团队模式下子 Agent 委托的最大深度。"),
            |ui| {
                runtime_slider_row(
                    ui,
                    theme,
                    t!("最大委托深度"),
                    "team.maxDelegationDepth",
                    &mut runtime,
                    1.0,
                    10.0,
                    1.0,
                    "",
                );
            },
        );
        ui.add_space(12.0);
        crate::modules::section(
            ui,
            theme,
            t!("记忆与知识库"),
            t!("控制每次 Turn 召回的记忆和知识库搜索数量。"),
            |ui| {
                runtime_slider_row(
                    ui,
                    theme,
                    t!("记忆召回数量"),
                    "memory.readTopK",
                    &mut runtime,
                    1.0,
                    20.0,
                    1.0,
                    "",
                );
                ui.add_space(12.0);
                runtime_slider_row(
                    ui,
                    theme,
                    t!("知识库搜索数量"),
                    "knowledge.searchTopK",
                    &mut runtime,
                    1.0,
                    20.0,
                    1.0,
                    "",
                );
                ui.add_space(12.0);
                runtime_slider_row(
                    ui,
                    theme,
                    t!("章节合并预算"),
                    "knowledge.chapterMaxTokens",
                    &mut runtime,
                    128.0,
                    2048.0,
                    64.0,
                    "",
                );
                ui.add_space(12.0);
                let mut hybrid = rt_bool(&runtime, "knowledge.vectorHybrid", false);
                if crate::modules::setting_toggle(
                    ui,
                    theme,
                    t!("向量混合检索"),
                    t!("在 BM25 之外启用向量召回。"),
                    &mut hybrid,
                ) {
                    rt_set(
                        &mut runtime,
                        "knowledge.vectorHybrid",
                        serde_json::json!(hybrid),
                    );
                }
            },
        );
        ui.add_space(12.0);
        crate::modules::section(
            ui,
            theme,
            t!("本地工具"),
            t!("限制单次工具结果进入上下文的最大长度。"),
            |ui| {
                runtime_slider_row(
                    ui,
                    theme,
                    t!("工具输出上限（字节）"),
                    "tools.maxOutputChars",
                    &mut runtime,
                    4096.0,
                    204800.0,
                    1024.0,
                    "",
                );
            },
        );
        ui.add_space(12.0);
        crate::modules::section(
            ui,
            theme,
            t!("审批"),
            t!("自动批准以及权限模式。"),
            |ui| {
                let mut auto_approve = rt_bool(&runtime, "autoApprove", false);
                if crate::modules::setting_toggle(
                    ui,
                    theme,
                    t!("自动批准"),
                    t!("强沙箱下跳过多数等待，但不会跳过危险命令。"),
                    &mut auto_approve,
                ) {
                    rt_set(&mut runtime, "autoApprove", serde_json::json!(auto_approve));
                }
                ui.add_space(12.0);
                crate::modules::setting_row(ui, theme, t!("权限模式"), "", |ui| {
                    let modes = [
                        ("discuss".to_owned(), t!("讨论")),
                        ("plan".to_owned(), t!("计划")),
                        ("interactive".to_owned(), t!("交互")),
                        ("auto".to_owned(), t!("自动")),
                    ];
                    let mut current = rt_string(&runtime, "permissionMode", "interactive");
                    if Select::new("native-runtime-permission", &mut current, &modes)
                        .width(ui.available_width())
                        .show(ui)
                        .changed()
                    {
                        rt_set(&mut runtime, "permissionMode", serde_json::json!(current));
                    }
                });
            },
        );
        ui.add_space(12.0);
        let sandbox_enabled = rt_bool(&runtime, "sandbox.enabled", true);
        let sandbox_backend = rt_string(&runtime, "sandbox.backend", "");
        let container_backend = matches!(
            sandbox_backend.as_str(),
            "podman" | "docker" | "apple-container"
        );
        let sandbox_backends = status
            .get("sandbox")
            .and_then(|status| status.get("backends"))
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        crate::modules::section(
            ui,
            theme,
            t!("沙箱"),
            t!("限制文件系统与网络访问；容器后端可隔离命令执行。"),
            |ui| {
                let mut enabled = sandbox_enabled;
                if crate::modules::setting_toggle(ui, theme, t!("启用沙箱"), "", &mut enabled) {
                    rt_set(&mut runtime, "sandbox.enabled", serde_json::json!(enabled));
                }
                if !enabled {
                    return;
                }
                ui.add_space(12.0);
                crate::modules::setting_row(ui, theme, t!("后端"), "", |ui| {
                    let mut options = vec![(String::new(), t!("自动"))];
                    if sandbox_backends.is_empty() {
                        options.extend([
                            ("seatbelt".to_owned(), "seatbelt"),
                            ("podman".to_owned(), "podman"),
                            ("docker".to_owned(), "docker"),
                            ("apple-container".to_owned(), "apple-container"),
                        ]);
                    } else {
                        for backend in &sandbox_backends {
                            let name = backend
                                .get("name")
                                .and_then(|value| value.as_str())
                                .unwrap_or("");
                            if !name.is_empty()
                                && backend
                                    .get("available")
                                    .and_then(|value| value.as_bool())
                                    .unwrap_or(false)
                            {
                                options.push((name.to_owned(), name));
                            }
                        }
                    }
                    if !options.iter().any(|(value, _)| value == &sandbox_backend) {
                        options.push((sandbox_backend.clone(), sandbox_backend.as_str()));
                    }
                    let mut current = sandbox_backend.clone();
                    if Select::new("native-runtime-sandbox-backend", &mut current, &options)
                        .width(ui.available_width())
                        .show(ui)
                        .changed()
                    {
                        rt_set(&mut runtime, "sandbox.backend", serde_json::json!(current));
                    }
                });
                for backend in &sandbox_backends {
                    if backend
                        .get("available")
                        .and_then(|value| value.as_bool())
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    let name = backend
                        .get("name")
                        .and_then(|value| value.as_str())
                        .unwrap_or("");
                    let reason = backend
                        .get("reason")
                        .and_then(|value| value.as_str())
                        .unwrap_or(t!("不可用"));
                    ui.label(
                        RichText::new(format!("{name}：{reason}"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    );
                }
                ui.add_space(12.0);
                ui.columns(2, |columns| {
                    crate::modules::field(&mut columns[0], theme, t!("沙箱模式"), "", |ui| {
                        let modes = [
                            ("read-only".to_owned(), t!("只读")),
                            ("workspace-write".to_owned(), t!("工作区可写")),
                            ("danger-full-access".to_owned(), t!("完全访问")),
                        ];
                        let mut current = rt_string(&runtime, "sandbox.mode", "workspace-write");
                        if Select::new("native-runtime-sandbox-mode", &mut current, &modes)
                            .width(ui.available_width())
                            .show(ui)
                            .changed()
                        {
                            rt_set(&mut runtime, "sandbox.mode", serde_json::json!(current));
                        }
                    });
                    crate::modules::field(&mut columns[1], theme, t!("网络"), "", |ui| {
                        let networks = [
                            ("deny".to_owned(), t!("禁止")),
                            ("allowlist".to_owned(), t!("仅白名单")),
                            ("allow".to_owned(), t!("允许")),
                        ];
                        let mut current = rt_string(&runtime, "sandbox.network", "deny");
                        if Select::new("native-runtime-sandbox-network", &mut current, &networks)
                            .width(ui.available_width())
                            .show(ui)
                            .changed()
                        {
                            rt_set(&mut runtime, "sandbox.network", serde_json::json!(current));
                        }
                    });
                });
                if rt_string(&runtime, "sandbox.network", "deny") == "allowlist" {
                    ui.add_space(12.0);
                    let mut domains =
                        rt_string_list(&runtime, "sandbox.allowlistDomains").join("\n");
                    crate::modules::field(
                        ui,
                        theme,
                        t!("允许的域名"),
                        t!("每行一个域名，支持 *.example.com。"),
                        |ui| {
                            let mut text = domains.clone();
                            if TextInput::new(&mut text)
                                .accessible_name(t!("允许的域名"))
                                .multiline(5)
                                .show(ui)
                                .changed()
                            {
                                domains = text;
                            }
                        },
                    );
                    let mut apply_preset: Option<&[&str]> = None;
                    ui.horizontal_wrapped(|ui| {
                        if Button::new(t!("开发依赖"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            apply_preset = Some(ALLOWLIST_DEV_DEPS);
                        }
                        if Button::new(t!("Web 搜索"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            apply_preset = Some(ALLOWLIST_WEB_SEARCH);
                        }
                        for (label, preset) in [
                            ("Alpine", ALLOWLIST_ALPINE),
                            ("Debian", ALLOWLIST_DEBIAN),
                            ("npm", ALLOWLIST_NPM),
                            ("Go", ALLOWLIST_GO),
                            ("Python", ALLOWLIST_PYTHON),
                            ("crates", ALLOWLIST_CRATES),
                            ("GitHub", ALLOWLIST_GITHUB),
                        ] {
                            if Button::new(label)
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                apply_preset = Some(preset);
                            }
                        }
                    });
                    if let Some(preset) = apply_preset {
                        let mut current: Vec<String> = domains
                            .split(['\n', ','])
                            .map(|item| item.trim().to_owned())
                            .filter(|item| !item.is_empty())
                            .collect();
                        for domain in preset {
                            if !current.iter().any(|item| item.eq_ignore_ascii_case(domain)) {
                                current.push((*domain).to_owned());
                            }
                        }
                        domains = current.join("\n");
                        rt_set(
                            &mut runtime,
                            "sandbox.network",
                            serde_json::json!("allowlist"),
                        );
                    }
                    let list: Vec<String> = domains
                        .split(['\n', ','])
                        .map(|item| item.trim().to_owned())
                        .filter(|item| !item.is_empty())
                        .collect();
                    rt_set(
                        &mut runtime,
                        "sandbox.allowlistDomains",
                        serde_json::json!(list),
                    );
                }
                if container_backend {
                    ui.add_space(12.0);
                    ui.columns(2, |columns| {
                        crate::modules::field(
                            &mut columns[0],
                            theme,
                            t!("容器镜像"),
                            t!("选择要使用的容器镜像；下载后自动使用，无需填写镜像地址。"),
                            |ui| {
                                let mut current = if self.runtime_custom_image
                                    || !rt_string(&runtime, "sandbox.image", "").trim().is_empty()
                                {
                                    "custom".to_owned()
                                } else {
                                    rt_string(&runtime, "sandbox.profile", "cli")
                                };
                                let cli_label = format!(
                                    "{} · {}",
                                    t!("非桌面 (CLI)"),
                                    if tar_profile_present(&status, "tarVariants") {
                                        t!("已下载")
                                    } else {
                                        t!("未下载")
                                    }
                                );
                                let desktop_label = format!(
                                    "{} · {}",
                                    t!("桌面"),
                                    if tar_profile_present(&status, "desktopTarVariants") {
                                        t!("已下载")
                                    } else {
                                        t!("未下载")
                                    }
                                );
                                let options = [
                                    ("cli".to_owned(), cli_label.as_str()),
                                    ("desktop".to_owned(), desktop_label.as_str()),
                                    ("custom".to_owned(), t!("自定义镜像")),
                                ];
                                let trigger = match current.as_str() {
                                    "desktop" => t!("桌面"),
                                    "custom" => t!("自定义镜像"),
                                    _ => t!("非桌面 (CLI)"),
                                };
                                if Select::new("native-runtime-env-profile", &mut current, &options)
                                    .trigger_label(trigger)
                                    .width(ui.available_width())
                                    .show(ui)
                                    .changed()
                                {
                                    if current == "custom" {
                                        self.runtime_custom_image = true;
                                    } else {
                                        self.runtime_custom_image = false;
                                        rt_set(
                                            &mut runtime,
                                            "sandbox.profile",
                                            serde_json::json!(current.clone()),
                                        );
                                        // Profiles use different images; never carry stale overrides across profiles.
                                        rt_set(
                                            &mut runtime,
                                            "sandbox.image",
                                            serde_json::json!(""),
                                        );
                                        rt_set(
                                            &mut runtime,
                                            "sandbox.tarPath",
                                            serde_json::json!(""),
                                        );
                                        if current == "desktop"
                                            && rt_string(&runtime, "sandbox.network", "deny")
                                                == "deny"
                                        {
                                            rt_set(
                                                &mut runtime,
                                                "sandbox.network",
                                                serde_json::json!("allow"),
                                            );
                                        }
                                    }
                                }
                            },
                        );
                        crate::modules::field(
                            &mut columns[1],
                            theme,
                            t!("工作区挂载"),
                            "",
                            |ui| {
                                let mut value = rt_string(&runtime, "sandbox.workspaceMount", "");
                                if TextInput::new(&mut value)
                                    .accessible_name(t!("工作区挂载"))
                                    .placeholder("/workspace")
                                    .show(ui)
                                    .changed()
                                {
                                    rt_set(
                                        &mut runtime,
                                        "sandbox.workspaceMount",
                                        serde_json::json!(value),
                                    );
                                }
                            },
                        );
                    });
                    let profile = rt_string(&runtime, "sandbox.profile", "cli");
                    if profile == "desktop" {
                        ui.add_space(12.0);
                        runtime_number_row(
                            ui,
                            theme,
                            t!("桌面宽度"),
                            "sandbox.desktopWidth",
                            &mut runtime,
                            640.0,
                            3840.0,
                            1.0,
                        );
                        ui.add_space(12.0);
                        runtime_number_row(
                            ui,
                            theme,
                            t!("桌面高度"),
                            "sandbox.desktopHeight",
                            &mut runtime,
                            480.0,
                            2160.0,
                            1.0,
                        );
                        ui.add_space(12.0);
                        runtime_number_row(
                            ui,
                            theme,
                            t!("截图最大边"),
                            "sandbox.desktopMaxShotEdge",
                            &mut runtime,
                            256.0,
                            2048.0,
                            1.0,
                        );
                    }
                    let custom_image = self.runtime_custom_image
                        || !rt_string(&runtime, "sandbox.image", "").trim().is_empty();
                    if custom_image {
                        ui.add_space(12.0);
                        ui.columns(2, |columns| {
                            crate::modules::field(&mut columns[0], theme, t!("镜像"), "", |ui| {
                                let mut value = rt_string(&runtime, "sandbox.image", "");
                                if TextInput::new(&mut value)
                                    .accessible_name(t!("镜像"))
                                    .placeholder("localhost/danmo-work-env:bundled")
                                    .show(ui)
                                    .changed()
                                {
                                    rt_set(&mut runtime, "sandbox.image", serde_json::json!(value));
                                }
                            });
                            crate::modules::field(
                                &mut columns[1],
                                theme,
                                t!("离线镜像包"),
                                "",
                                |ui| {
                                    let mut value = rt_string(&runtime, "sandbox.tarPath", "");
                                    if TextInput::new(&mut value)
                                        .accessible_name(t!("离线镜像包"))
                                        .placeholder("~/.danmo-work/env/*.tar.gz")
                                        .show(ui)
                                        .changed()
                                    {
                                        rt_set(
                                            &mut runtime,
                                            "sandbox.tarPath",
                                            serde_json::json!(value),
                                        );
                                    }
                                },
                            );
                        });
                    }
                    ui.add_space(12.0);
                    ui.columns(2, |columns| {
                        crate::modules::field(&mut columns[0], theme, t!("CPU"), "", |ui| {
                            let mut value = rt_string(&runtime, "sandbox.resources.cpus", "");
                            if TextInput::new(&mut value)
                                .accessible_name("CPU")
                                .placeholder("2")
                                .show(ui)
                                .changed()
                            {
                                rt_set(
                                    &mut runtime,
                                    "sandbox.resources.cpus",
                                    serde_json::json!(value),
                                );
                            }
                        });
                        crate::modules::field(&mut columns[1], theme, t!("内存"), "", |ui| {
                            let mut value = rt_string(&runtime, "sandbox.resources.memory", "");
                            if TextInput::new(&mut value)
                                .accessible_name(t!("内存"))
                                .placeholder("4g")
                                .show(ui)
                                .changed()
                            {
                                rt_set(
                                    &mut runtime,
                                    "sandbox.resources.memory",
                                    serde_json::json!(value),
                                );
                            }
                        });
                    });
                    ui.add_space(12.0);
                    for (group_profile, group_label, variants_key) in [
                        ("cli", t!("非桌面 (CLI)"), "tarVariants"),
                        ("desktop", t!("桌面"), "desktopTarVariants"),
                    ] {
                        ui.label(
                            RichText::new(group_label)
                                .font(theme.medium_font(13.0))
                                .color(theme.palette.label_primary),
                        );
                        let variants = status
                            .get("environment")
                            .and_then(|value| value.get(variants_key))
                            .and_then(|value| value.as_array())
                            .cloned()
                            .unwrap_or_else(|| {
                                ["amd64", "arm64"].into_iter().map(|arch| {
                                    let asset = if group_profile == "desktop" {
                                        format!("danmo-work-env-desktop-linux-{arch}.tar.gz")
                                    } else {
                                        format!("danmo-work-env-linux-{arch}.tar.gz")
                                    };
                                    serde_json::json!({
                                        "arch":arch,
                                        "profile":group_profile,
                                        "recommended":arch == std::env::consts::ARCH || (arch == "arm64" && std::env::consts::ARCH == "aarch64"),
                                        "downloadUrl":format!("https://github.com/danmo-ai/danmo-work/releases/latest/download/{asset}"),
                                    })
                                }).collect()
                            });
                        for variant in &variants {
                            let arch = variant.get("arch").and_then(|v| v.as_str()).unwrap_or("");
                            let present = variant
                                .get("present")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            let recommended = variant
                                .get("recommended")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            ui.horizontal(|ui| {
                                let label = if present {
                                    format!("{} {arch}", t!("重新下载镜像包"))
                                } else {
                                    format!("{} {arch}", t!("下载镜像包"))
                                };
                                if Button::new(label.as_str())
                                    .size(ControlSize::Small)
                                    .enabled(self.runtime_downloading.is_none())
                                    .show(ui)
                                    .clicked()
                                {
                                    download_tar =
                                        Some((arch.to_owned(), group_profile.to_owned()));
                                }
                                if recommended {
                                    Badge::new(t!("推荐")).bordered(false).show(ui);
                                }
                                if present {
                                    if let Some(bytes) =
                                        variant.get("bytes").and_then(|v| v.as_i64())
                                    {
                                        ui.label(
                                            RichText::new(format_size_bytes(bytes))
                                                .font(
                                                    danmo_ui::theme(ui.ctx())
                                                        .font_id(TextRole::Caption),
                                                )
                                                .color(theme.palette.label_tertiary),
                                        );
                                    }
                                }
                                if let Some(url) =
                                    variant.get("downloadUrl").and_then(|v| v.as_str())
                                {
                                    ui.hyperlink_to(t!("发布包"), url);
                                }
                            });
                            if let Some(path) = variant
                                .get("path")
                                .and_then(|v| v.as_str())
                                .filter(|path| !path.is_empty())
                            {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(path)
                                            .font(
                                                danmo_ui::theme(ui.ctx())
                                                    .font_id(TextRole::Caption),
                                            )
                                            .color(theme.palette.label_tertiary),
                                    )
                                    .truncate(),
                                );
                            }
                        }
                        ui.add_space(8.0);
                    }
                }
                runtime_status_block(ui, theme, t!("沙箱状态"), status.get("sandbox"));
            },
        );
        ui.add_space(12.0);
        let browser_enabled = rt_bool(&runtime, "browser.enabled", true);
        crate::modules::section(
            ui,
            theme,
            t!("无头浏览器"),
            t!("web_search / web_fetch 与页面自动化使用的浏览器。"),
            |ui| {
                let mut enabled = browser_enabled;
                if crate::modules::setting_toggle(ui, theme, t!("启用浏览器"), "", &mut enabled)
                {
                    rt_set(&mut runtime, "browser.enabled", serde_json::json!(enabled));
                }
                if enabled {
                    ui.add_space(12.0);
                    ui.columns(2, |columns| {
                        crate::modules::field(
                            &mut columns[0],
                            theme,
                            t!("可执行文件"),
                            "",
                            |ui| {
                                let mut value = rt_string(&runtime, "browser.executablePath", "");
                                if TextInput::new(&mut value)
                                    .accessible_name(t!("可执行文件"))
                                    .placeholder("/Applications/Google Chrome.app/…")
                                    .show(ui)
                                    .changed()
                                {
                                    rt_set(
                                        &mut runtime,
                                        "browser.executablePath",
                                        serde_json::json!(value),
                                    );
                                }
                            },
                        );
                        crate::modules::field(&mut columns[1], theme, "CDP URL", "", |ui| {
                            let mut value = rt_string(&runtime, "browser.cdpUrl", "");
                            if TextInput::new(&mut value)
                                .accessible_name("CDP URL")
                                .placeholder("http://127.0.0.1:9222")
                                .show(ui)
                                .changed()
                            {
                                rt_set(&mut runtime, "browser.cdpUrl", serde_json::json!(value));
                            }
                        });
                    });
                    runtime_status_block(ui, theme, t!("浏览器状态"), status.get("browser"));
                }
            },
        );
        ui.add_space(12.0);
        let computer_enabled = rt_bool(&runtime, "computer.enabled", false);
        crate::modules::section(
            ui,
            theme,
            t!("桌面控制 (Computer Use)"),
            t!("允许 Agent 截屏并操作桌面。"),
            |ui| {
                let mut enabled = computer_enabled;
                if crate::modules::setting_toggle(ui, theme, t!("启用桌面控制"), "", &mut enabled)
                {
                    rt_set(&mut runtime, "computer.enabled", serde_json::json!(enabled));
                }
                if enabled {
                    ui.add_space(12.0);
                    crate::modules::setting_row(ui, theme, t!("目标"), "", |ui| {
                        let targets = [
                            ("auto".to_owned(), t!("自动")),
                            ("host".to_owned(), t!("宿主机")),
                            ("sandbox".to_owned(), t!("沙箱")),
                        ];
                        let mut current = rt_string(&runtime, "computer.target", "auto");
                        if Select::new("native-runtime-computer-target", &mut current, &targets)
                            .width(ui.available_width())
                            .show(ui)
                            .changed()
                        {
                            rt_set(&mut runtime, "computer.target", serde_json::json!(current));
                        }
                    });
                    ui.add_space(12.0);
                    crate::modules::setting_row(ui, theme, t!("显示器"), "", |ui| {
                        let mut value = rt_string(&runtime, "computer.display", "");
                        if TextInput::new(&mut value)
                            .accessible_name(t!("显示器"))
                            .placeholder(":0")
                            .show(ui)
                            .changed()
                        {
                            rt_set(&mut runtime, "computer.display", serde_json::json!(value));
                        }
                    });
                    runtime_status_block(ui, theme, t!("桌面控制状态"), status.get("computer"));
                }
            },
        );
        ui.add_space(12.0);
        let compaction_enabled = rt_bool(&runtime, "compaction.enabled", true);
        crate::modules::section(
            ui,
            theme,
            t!("上下文压缩"),
            t!("水位按模型窗口扣除输出预留后的输入预算计算。"),
            |ui| {
                let mut enabled = compaction_enabled;
                if crate::modules::setting_toggle(ui, theme, t!("启用上下文压缩"), "", &mut enabled)
                {
                    rt_set(
                        &mut runtime,
                        "compaction.enabled",
                        serde_json::json!(enabled),
                    );
                }
                if enabled {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new(t!("轻量裁剪"))
                            .font(theme.medium_font(13.0))
                            .color(theme.palette.label_primary),
                    );
                    ui.label(t!(
                        "先缩短旧工具输出。超过 4 KiB 的已完成文件修改入参可换成可召回的短记录。"
                    ));
                    ui.add_space(8.0);
                    let watermarks = CompactionWatermarks::from_runtime(&runtime);
                    ui.label(t!("达到 {}% 时触发轻量裁剪，最高为 70%。").replace(
                        "{}",
                        &format!("{:.0}", watermarks.in_turn.min(0.70) * 100.0),
                    ));
                    runtime_ratio_row(
                        ui,
                        theme,
                        t!("轻量裁剪目标水位"),
                        t!("尽量回收到该水位，保留工具历史与召回线索。"),
                        "compaction.lowWaterRatio",
                        &mut runtime,
                        watermarks.light_target,
                        (watermarks.in_turn - 0.01).max(0.01),
                    );
                    ui.add_space(12.0);
                    runtime_number_row(
                        ui,
                        theme,
                        t!("旧工具结果截断阈值（字节）"),
                        "compaction.toolTruncate",
                        &mut runtime,
                        1.0,
                        32768.0,
                        1.0,
                    );
                    ui.add_space(12.0);
                    runtime_number_row(
                        ui,
                        theme,
                        t!("保护的最近工具批次数上限"),
                        "compaction.keepRecentToolSteps",
                        &mut runtime,
                        1.0,
                        20.0,
                        1.0,
                    );

                    ui.add_space(16.0);
                    ui.label(
                        RichText::new(t!("深度摘要"))
                            .font(theme.medium_font(13.0))
                            .color(theme.palette.label_primary),
                    );
                    ui.label(t!(
                        "轻量裁剪后重新估算。同一会话串行生成增量摘要，保存检查点后继续。"
                    ));
                    ui.add_space(8.0);
                    let mut model = rt_string(&runtime, "compaction.model", "");
                    crate::modules::setting_row(
                        ui,
                        theme,
                        t!("摘要模型"),
                        t!("留空时使用当前会话模型。"),
                        |ui| {
                            if TextInput::new(&mut model)
                                .accessible_name(t!("摘要模型"))
                                .placeholder(t!("跟随当前模型"))
                                .show(ui)
                                .changed()
                            {
                                rt_set(&mut runtime, "compaction.model", serde_json::json!(model));
                            }
                        },
                    );
                    ui.add_space(12.0);
                    runtime_ratio_row(
                        ui,
                        theme,
                        t!("Turn 内摘要触发水位"),
                        t!("轻量裁剪后仍达到此水位时尝试生成摘要。"),
                        "compaction.triggerRatio",
                        &mut runtime,
                        watermarks.in_turn,
                        1.0,
                    );
                    ui.add_space(12.0);
                    let watermarks = CompactionWatermarks::from_runtime(&runtime);
                    runtime_ratio_row(
                        ui,
                        theme,
                        t!("轮结束摘要水位"),
                        t!("Turn 结束后用同一策略检查。已有检查点时，常规摘要要求新增可摘要内容至少占输入预算的 15%。"),
                        "compaction.afterTurnRatio",
                        &mut runtime,
                        watermarks.after_turn,
                        watermarks.in_turn.min(0.99),
                    );
                    ui.add_space(12.0);
                    let watermarks = CompactionWatermarks::from_runtime(&runtime);
                    runtime_ratio_row(
                        ui,
                        theme,
                        t!("摘要后目标水位"),
                        t!("摘要与保留的近期原文合计目标，同时受完整消息块约束。"),
                        "compaction.targetRatio",
                        &mut runtime,
                        watermarks.summary_target,
                        watermarks.after_turn * 0.9,
                    );
                    ui.add_space(12.0);
                    runtime_slider_row(
                        ui,
                        theme,
                        t!("近期原文保留上限"),
                        "compaction.cutTokens",
                        &mut runtime,
                        1.0,
                        64000.0,
                        1.0,
                        " Token",
                    );
                    ui.add_space(12.0);
                    runtime_slider_row(
                        ui,
                        theme,
                        t!("摘要输出上限"),
                        "compaction.maxSummaryTokens",
                        &mut runtime,
                        1.0,
                        32768.0,
                        1.0,
                        " Token",
                    );
                    ui.label(t!("摘要输出还受可用输入预算的 10% 限制。达到 92% 或模型报上下文溢出时，允许应急删除完整的旧历史块。"));
                }
            },
        );
        ui.add_space(12.0);
        crate::modules::section(
            ui,
            theme,
            t!("历史保留"),
            t!("0 表示不按时间清理历史。"),
            |ui| {
                runtime_number_row(
                    ui,
                    theme,
                    t!("历史最长保留天数"),
                    "retention.historyMaxAgeDays",
                    &mut runtime,
                    0.0,
                    3650.0,
                    1.0,
                );
            },
        );
        ui.add_space(12.0);
        crate::modules::section(
            ui,
            theme,
            t!("表格存储"),
            t!("限制 Agent 表格的行数和体积。"),
            |ui| {
                runtime_number_row(
                    ui,
                    theme,
                    t!("单次写入最多行数"),
                    "table.maxRowsPerUpsert",
                    &mut runtime,
                    1.0,
                    500.0,
                    1.0,
                );
                ui.add_space(12.0);
                runtime_number_row(
                    ui,
                    theme,
                    t!("每回合最多写入行数"),
                    "table.maxRowsPerTurn",
                    &mut runtime,
                    1.0,
                    2000.0,
                    1.0,
                );
                ui.add_space(12.0);
                runtime_number_row(
                    ui,
                    theme,
                    t!("每表最多行数"),
                    "table.maxRowsPerTable",
                    &mut runtime,
                    100.0,
                    200000.0,
                    100.0,
                );
                ui.add_space(12.0);
                runtime_number_row(
                    ui,
                    theme,
                    t!("单行最多字节"),
                    "table.maxRowBytes",
                    &mut runtime,
                    1024.0,
                    262144.0,
                    1024.0,
                );
                ui.add_space(12.0);
                runtime_number_row(
                    ui,
                    theme,
                    t!("每个范围最多表数"),
                    "table.maxTablesPerScope",
                    &mut runtime,
                    1.0,
                    1000.0,
                    1.0,
                );
                ui.add_space(12.0);
                runtime_number_row(
                    ui,
                    theme,
                    t!("查询默认行数"),
                    "table.queryDefaultLimit",
                    &mut runtime,
                    1.0,
                    200.0,
                    1.0,
                );
                ui.add_space(12.0);
                runtime_number_row(
                    ui,
                    theme,
                    t!("查询最多行数"),
                    "table.queryMaxLimit",
                    &mut runtime,
                    1.0,
                    1000.0,
                    1.0,
                );
                ui.add_space(12.0);
                runtime_number_row(
                    ui,
                    theme,
                    t!("单行最多字符"),
                    "table.maxRowChars",
                    &mut runtime,
                    100.0,
                    32000.0,
                    100.0,
                );
            },
        );
        let body = serde_json::json!({ "runtime": runtime });
        self.runtime_json = runtime;
        if save && !self.runtime_saving {
            if self.network {
                self.runtime_saving = true;
                let api = self.api.clone();
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let message = Loaded::RuntimeSaveDone {
                        result: api.put_app_config(body),
                    };
                    let _ = tx.send(message);
                    ctx.request_repaint();
                });
            } else {
                self.toasts
                    .success(&self.ctx, t!("运行时配置已保存（演示数据）"));
            }
        }
        if let Some((arch, profile)) = download_tar {
            self.runtime_downloading = Some(format!("{profile}:{arch}"));
            if self.network {
                let api = self.api.clone();
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let message = match api.download_environment_tar(&arch, &profile) {
                        Ok(_) => Loaded::Toast {
                            success: true,
                            message: format!("{} {}", t!("镜像包已下载"), arch),
                        },
                        Err(error) => Loaded::Toast {
                            success: false,
                            message: error,
                        },
                    };
                    let _ = tx.send(message);
                    let _ = tx.send(Loaded::RuntimeDownloadDone);
                    ctx.request_repaint();
                });
            } else {
                self.toasts
                    .success(&self.ctx, t!("镜像包已下载（演示数据）"));
                self.runtime_downloading = None;
                self.runtime_status.reset();
            }
        }
    }

    fn settings_channel(&mut self, ui: &mut egui::Ui, theme: &Theme, channel: &str, title: &str) {
        let mut module = crate::modules::ModuleCtx {
            api: &self.api,
            ctx: &self.ctx,
            theme,
            network: self.network,
            toasts: &mut self.toasts,
        };
        self.channels_module.show(
            ui,
            &mut module,
            channel,
            title,
            &crate::settings::channels::ChannelCatalog {
                agents: &self.agents,
                models: &self.models,
                projects: &self.projects,
            },
        );
    }
    fn settings_market(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let mut module = crate::modules::ModuleCtx {
            api: &self.api,
            ctx: &self.ctx,
            theme,
            network: self.network,
            toasts: &mut self.toasts,
        };
        self.market_module.show(ui, &mut module);
    }
    fn settings_providers(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let mut add = false;
        if let Some(id) = self.provider_delete.clone() {
            let mut open = true;
            let name = self
                .model_providers
                .iter()
                .find(|config| config.id == id)
                .map(|config| config.name.clone())
                .unwrap_or_default();
            let message = format!("{} {}", t!("删除该模型提供商后无法恢复："), name);
            let confirmed = danmo_ui::widgets::confirm(
                ui.ctx(),
                "native-provider-delete",
                &mut open,
                t!("删除模型服务"),
                message.as_str(),
                t!("确认删除"),
                t!("取消"),
                true,
            );
            if confirmed {
                self.delete_provider(id);
            }
            if !open || confirmed {
                self.provider_delete = None;
            }
        }
        crate::modules::pane_title_action(ui, theme, t!("提供商"), |ui| {
            if Button::primary(t!("添加提供商"))
                .enabled(!self.settings_loading)
                .show(ui)
                .clicked()
            {
                add = true;
            }
        });
        if let Some(storage) = &self.model_secret_storage {
            let backend = match storage.backend.as_str() {
                "system-keychain" => t!("系统钥匙串"),
                "environment" => t!("环境主密钥"),
                "local-file" if storage.fallback => t!("本地密钥文件（系统钥匙串不可用）"),
                "local-file" => t!("本地密钥文件"),
                _ => t!("密钥存储不可用"),
            };
            ui.horizontal_wrapped(|ui| {
                Badge::new(backend).bordered(false).show(ui);
                let detail = if storage.pending_migration > 0 {
                    t!("{} 条旧密文将在使用时自动迁移。")
                        .replace("{}", &storage.pending_migration.to_string())
                } else {
                    t!("提供商密钥仅以密文保存，不会回显。").to_owned()
                };
                ui.label(
                    RichText::new(detail)
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .color(if storage.fallback {
                            theme.palette.warning
                        } else {
                            theme.palette.label_tertiary
                        }),
                );
            });
            ui.add_space(12.0);
        }
        if self.settings_loading && self.model_providers.is_empty() {
            crate::modules::loading_block(ui);
            return;
        }
        if let Some(error) = self.settings_error.clone() {
            crate::modules::error_block(ui, &error);
            ui.add_space(12.0);
        }
        let mut configs = self.model_providers.clone();
        configs.sort_by_key(|config| config.name.to_lowercase());
        if configs.is_empty() {
            crate::modules::empty_block(
                ui,
                Icon::Sliders,
                t!("还没有模型提供商"),
                t!("点击右上角“添加提供商”，连接账号并启用模型。"),
            );
        }
        let mut edit: Option<String> = None;
        let mut refresh_models: Option<String> = None;
        let mut toggles: Vec<(String, String, bool)> = Vec::new();
        for config in &configs {
            let enabled_count = config.models.iter().filter(|model| model.enabled).count();
            crate::modules::section(ui, theme, "", "", |ui| {
                ui.horizontal(|ui| {
                    crate::modules::provider_avatar(ui, theme, &config.id, &config.name);
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(config.name.as_str())
                                    .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Nav))
                                    .strong()
                                    .color(theme.palette.label_primary),
                            )
                            .truncate(),
                        );
                        ui.horizontal(|ui| {
                            Badge::new(crate::i18n::fill(
                                t!("{enabled_count} 个可用模型"),
                                &[("enabled_count", enabled_count.to_string())],
                            ))
                            .bordered(false)
                            .show(ui);
                            if !config.account.is_empty() {
                                Badge::new(t!("已连接 · {}").replace("{}", &config.account))
                                    .bordered(false)
                                    .show(ui);
                            } else if config.auth_method == "environment" {
                                Badge::new(t!("环境变量")).bordered(false).show(ui);
                            }
                        });
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if Button::danger(t!("删除"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            self.provider_delete = Some(config.id.clone());
                        }
                        if Button::new(t!("连接设置"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            edit = Some(config.id.clone());
                        }
                        if Button::new(
                            if self.provider_refreshing.as_deref() == Some(config.id.as_str()) {
                                t!("刷新中")
                            } else {
                                t!("刷新模型")
                            },
                        )
                        .size(ControlSize::Small)
                        .enabled(self.provider_refreshing.as_deref() != Some(config.id.as_str()))
                        .show(ui)
                        .clicked()
                        {
                            refresh_models = Some(config.id.clone());
                        }
                    });
                });
                if config.models.is_empty() {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(t!("还没有模型。编辑服务后刷新模型列表。"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    );
                } else {
                    ui.add_space(8.0);
                    for model in &config.models {
                        let busy = self
                            .model_busy
                            .contains(&model_task_key(&config.id, &model.name));
                        let mut enabled = model.enabled;
                        if crate::modules::setting_toggle(
                            ui,
                            theme,
                            model.name.as_str(),
                            "",
                            &mut enabled,
                        ) {
                            toggles.push((config.id.clone(), model.name.clone(), enabled));
                        }
                        if busy {
                            Spinner::new().show(ui);
                        }
                        ui.add_space(6.0);
                    }
                }
            });
            ui.add_space(12.0);
        }
        for (config_id, model, enabled) in toggles {
            self.toggle_model(config_id, model, enabled);
        }
        if let Some(id) = refresh_models {
            self.refresh_provider_models(id);
        }
        if add {
            self.open_provider_add();
        }
        if let Some(id) = edit {
            self.open_provider_connection(&id);
        }
    }
    fn toggle_model(&mut self, config_id: String, model: String, enabled: bool) {
        self.model_busy.insert(model_task_key(&config_id, &model));
        if !self.network {
            if let Some(config) = self
                .model_providers
                .iter_mut()
                .find(|config| config.id == config_id)
            {
                if let Some(item) = config.models.iter_mut().find(|item| item.name == model) {
                    item.enabled = enabled;
                }
            }
            self.model_busy.remove(&model_task_key(&config_id, &model));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = api.toggle_model(&config_id, &model, enabled);
            let message = match result {
                Ok(()) => {
                    let (configs, secret_storage) =
                        api.model_provider_settings().unwrap_or_default();
                    Loaded::Settings {
                        configs,
                        secret_storage,
                    }
                }
                Err(error) => Loaded::SettingsFailed { error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn delete_provider(&mut self, id: String) {
        self.provider_delete = None;
        if !self.network {
            self.model_providers.retain(|config| config.id != id);
            self.toasts
                .success(&self.ctx, t!("已删除模型服务（演示数据）"));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.delete_model_provider(&id) {
                Ok(()) => {
                    let (configs, secret_storage) =
                        api.model_provider_settings().unwrap_or_default();
                    Loaded::Settings {
                        configs,
                        secret_storage,
                    }
                }
                Err(error) => Loaded::SettingsFailed { error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn refresh_provider_models(&mut self, id: String) {
        if self.provider_refreshing.is_some() {
            return;
        }
        self.provider_refreshing = Some(id.clone());
        if !self.network {
            if let Some(config) = self
                .model_providers
                .iter_mut()
                .find(|config| config.id == id)
            {
                let name = format!("{}-new", config.name.to_lowercase().replace(' ', "-"));
                if !config.models.iter().any(|model| model.name == name) {
                    config.models.push(crate::api::ProviderModelDto {
                        name,
                        enabled: true,
                        ..Default::default()
                    });
                }
            }
            self.provider_refreshing = None;
            self.toasts
                .success(&self.ctx, t!("模型列表已刷新（演示数据）"));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            match api.refresh_model_provider(&id) {
                Ok(models) => {
                    let _ = tx.send(Loaded::ProviderModels {
                        config_id: id.clone(),
                        models: models.models,
                        base_url: models.base_url,
                    });
                    if let Ok((configs, secret_storage)) = api.model_provider_settings() {
                        let _ = tx.send(Loaded::Settings {
                            configs,
                            secret_storage,
                        });
                    }
                    let _ = tx.send(Loaded::Toast {
                        success: true,
                        message: t!("模型列表已刷新").to_owned(),
                    });
                    let _ = tx.send(Loaded::ProviderRefreshDone {
                        config_id: id.clone(),
                        error: None,
                    });
                }
                Err(error) => {
                    let _ = tx.send(Loaded::ProviderRefreshDone {
                        config_id: id.clone(),
                        error: Some(error),
                    });
                }
            }
            ctx.request_repaint();
        });
    }

    fn reset_provider_wizard(&mut self) {
        self.provider_edit = None;
        self.provider_form = (String::new(), String::new(), String::new(), String::new());
        self.provider_stage = ProviderStage::Catalog;
        self.provider_config_id.clear();
        self.provider_auth_busy = false;
        self.provider_error = None;
        self.provider_models.clear();
        self.provider_search.clear();
        self.provider_model_filter.clear();
        self.provider_suggested_base_url.clear();
        self.provider_existing_key.clear();
        self.provider_model_input.clear();
        self.provider_models_busy = false;
    }

    fn open_provider_add(&mut self) {
        self.reset_provider_wizard();
        self.provider_open = true;
    }

    fn open_provider_connection(&mut self, id: &str) {
        let Some(config) = self
            .model_providers
            .iter()
            .find(|item| item.id == id)
            .cloned()
        else {
            return;
        };
        self.reset_provider_wizard();
        self.provider_edit = Some(id.to_owned());
        self.provider_config_id = id.to_owned();
        self.provider_form = (
            config.catalog_provider_id.clone(),
            config.name,
            config.base_url,
            String::new(),
        );
        self.provider_models = config.models;
        self.provider_existing_key = if config.has_api_key {
            "present".into()
        } else {
            String::new()
        };
        self.provider_stage = ProviderStage::Connect;
        self.provider_open = true;
    }

    fn select_provider(&mut self, id: &str) {
        let Some(catalog) = self
            .provider_catalog
            .iter()
            .find(|item| item.id == id)
            .cloned()
        else {
            return;
        };
        let provider_id = available_provider_id(id, &self.model_providers);
        self.provider_edit = None;
        self.provider_config_id = provider_id;
        self.provider_form = (
            catalog.id.clone(),
            catalog.name,
            String::new(),
            String::new(),
        );
        self.provider_models.clear();
        self.provider_error = None;
        self.provider_stage = ProviderStage::Connect;
        self.refresh_wizard_models();
    }

    fn close_provider_dialog(&mut self) {
        self.provider_open = false;
        self.reset_provider_wizard();
    }

    fn save_provider_connection(&mut self) {
        if self.provider_auth_busy {
            return;
        }
        let (provider, name, base_url, api_key) = self.provider_form.clone();
        if name.trim().is_empty()
            || (api_key.trim().is_empty() && self.provider_existing_key.is_empty())
        {
            self.provider_error = Some(t!("请填写名称和 API Key。").into());
            return;
        }
        let provider_id = self.provider_config_id.clone();

        let existing_models = self.provider_models.clone();
        let has_api_key = !api_key.is_empty() || !self.provider_existing_key.is_empty();
        self.provider_error = None;
        if !self.network {
            let config = ModelProviderDto {
                id: provider_id.clone(),
                catalog_provider_id: provider,
                name,
                has_api_key,
                auth_method: "api-key".into(),
                env: Vec::new(),
                account: String::new(),
                enterprise_url: String::new(),
                base_url,
                models: existing_models,
                ..Default::default()
            };
            if let Some(current) = self
                .model_providers
                .iter_mut()
                .find(|item| item.id == provider_id)
            {
                *current = config;
            } else {
                self.model_providers.push(config);
            }
            self.provider_edit = Some(provider_id);
            self.provider_stage = ProviderStage::Models;
            self.toasts
                .success(&self.ctx, t!("提供商已连接（演示数据）"));
            return;
        }
        self.provider_auth_busy = true;
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let input = crate::api::ModelProviderInput {
                catalog_provider_id: &provider,
                protocol: "",
                name: &name,
                base_url: &base_url,
                api_key: &api_key,
                models: &existing_models,
            };
            let message = match api.save_model_provider(&provider_id, &input) {
                Ok(saved) => match api.fetch_catalog_models(&provider) {
                    Ok(catalog) => Loaded::ProviderConnected {
                        id: provider_id,
                        models: merge_provider_models(catalog.models, &saved.models),
                        base_url: catalog.base_url,
                        configs: api.model_providers().unwrap_or_default(),
                    },
                    Err(error) => Loaded::ProviderActionFailed {
                        id: provider_id,
                        error,
                    },
                },
                Err(error) => Loaded::ProviderActionFailed {
                    id: provider_id,
                    error,
                },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn finish_provider_models(&mut self) {
        if self.provider_auth_busy {
            return;
        }
        let (provider, name, base_url, _) = self.provider_form.clone();
        let provider_id = self.provider_config_id.clone();
        let models = self.provider_models.clone();
        if !self.network {
            if let Some(config) = self
                .model_providers
                .iter_mut()
                .find(|item| item.id == provider_id)
            {
                config.models = models;
            }
            self.provider_open = false;
            self.reset_provider_wizard();
            self.toasts
                .success(&self.ctx, t!("模型选择已保存（演示数据）"));
            return;
        }
        self.provider_auth_busy = true;
        self.provider_error = None;
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let input = crate::api::ModelProviderInput {
                catalog_provider_id: &provider,
                protocol: "",
                name: &name,
                base_url: &base_url,
                api_key: "",
                models: &models,
            };
            let message = match api.save_model_provider(&provider_id, &input) {
                Ok(_) => Loaded::ProviderSaved {
                    id: provider_id,
                    configs: api.model_providers().unwrap_or_default(),
                },
                Err(error) => Loaded::ProviderActionFailed {
                    id: provider_id,
                    error,
                },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn refresh_wizard_models(&mut self) {
        if self.provider_models_busy {
            return;
        }
        self.provider_models_busy = true;
        self.provider_error = None;
        let provider = self.provider_form.0.clone();
        if !self.network {
            let name = format!(
                "{}-new",
                if provider.is_empty() {
                    "demo-model"
                } else {
                    &provider
                }
            );
            if !self.provider_models.iter().any(|model| model.name == name) {
                self.provider_models.push(crate::api::ProviderModelDto {
                    name,
                    enabled: false,
                    ..Default::default()
                });
            }
            self.provider_models_busy = false;
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let edit_id = self.provider_edit.clone();
        let config_id = self.provider_config_id.clone();
        std::thread::spawn(move || {
            let result = match edit_id {
                Some(id) => api.refresh_model_provider(&id),
                None => api.fetch_catalog_models(&provider),
            };
            match result {
                Ok(models) => {
                    let _ = tx.send(Loaded::ProviderModels {
                        config_id: config_id.clone(),
                        models: models.models,
                        base_url: models.base_url,
                    });
                    let _ = tx.send(Loaded::ProviderRefreshDone {
                        config_id: config_id.clone(),
                        error: None,
                    });
                }
                Err(error) => {
                    let _ = tx.send(Loaded::ProviderRefreshDone {
                        config_id,
                        error: Some(error),
                    });
                }
            }
            ctx.request_repaint();
        });
    }

    fn provider_dialog_ui(&mut self, ctx: &Context) {
        if !self.provider_open {
            return;
        }
        let ctx = ctx.clone();
        let stage = self.provider_stage;
        let (provider, mut name, mut base_url, mut api_key) = self.provider_form.clone();
        let mut provider_search = self.provider_search.clone();
        let mut model_filter = self.provider_model_filter.clone();
        let mut models = self.provider_models.clone();
        let mut model_input = self.provider_model_input.clone();
        let busy = self.provider_models_busy || self.provider_auth_busy;
        let mut open = self.provider_open;
        let mut select = None;
        let mut back = false;
        let mut cancel = false;
        let mut connect = false;
        let mut finish = false;
        let mut refresh = false;
        let title = match stage {
            ProviderStage::Catalog => t!("添加提供商").to_owned(),
            ProviderStage::Connect => format!("{} {name}", t!("连接")),
            ProviderStage::Models => format!("{} {name} {}", t!("选择"), t!("的模型")),
        };
        danmo_ui::widgets::Dialog::new("native-new-provider", &title)
            .width(500.0)
            .close_on_backdrop(!busy)
            .show(&ctx, &mut open, |ui| {
                match stage {
                    ProviderStage::Catalog => {
                        ui.label(t!("搜索并选择要连接的模型服务。"));
                        ui.add_space(8.0);
                        TextInput::new(&mut provider_search)
                            .search(true)
                            .accessible_name(t!("搜索 Provider"))
                            .placeholder(t!("搜索 Provider / 厂商"))
                            .show(ui);
                        ui.add_space(8.0);
                        let query = provider_search.trim().to_lowercase();
                        let mut catalog = self
                            .provider_catalog
                            .iter()
                            .filter(|item| {
                                item.auth_methods
                                    .iter()
                                    .any(|method| method.kind == "api_key")
                                    && (query.is_empty()
                                        || item.id.to_lowercase().contains(&query)
                                        || item.name.to_lowercase().contains(&query))
                            })
                            .collect::<Vec<_>>();
                        catalog.sort_by(|left, right| {
                            provider_preference(&left.id)
                                .cmp(&provider_preference(&right.id))
                                .then(left.name.to_lowercase().cmp(&right.name.to_lowercase()))
                        });
                        ScrollArea::vertical()
                            .id_salt("native-provider-catalog")
                            .auto_shrink([false, true])
                            .max_height(420.0)
                            .show(ui, |ui| {
                                for item in catalog {
                                    if Button::new(&item.name).full_width().show(ui).clicked() {
                                        select = Some(item.id.clone());
                                    }
                                    ui.add_space(4.0);
                                }
                            });
                        if self.provider_catalog.is_empty() {
                            ui.label(
                                RichText::new(
                                    self.settings_error
                                        .as_deref()
                                        .unwrap_or(t!("提供商目录仍在加载。")),
                                )
                                .color(danmo_ui::theme(ui.ctx()).palette.warning),
                            );
                        }
                    }
                    ProviderStage::Connect => {
                        if Button::ghost(t!("选择提供商"))
                            .icon(Icon::ChevronLeft)
                            .enabled(!busy)
                            .show(ui)
                            .clicked()
                        {
                            back = true;
                        }
                        ui.add_space(16.0);
                        ui.horizontal(|ui| {
                            crate::modules::provider_avatar(
                                ui,
                                &danmo_ui::theme(ui.ctx()),
                                &provider,
                                &name,
                            );
                            ui.add_space(8.0);
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(&name)
                                        .strong()
                                        .size(16.0)
                                        .color(danmo_ui::theme(ui.ctx()).palette.label_primary),
                                );
                                ui.label(
                                    RichText::new(t!("使用 API Key 连接"))
                                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                        .color(danmo_ui::theme(ui.ctx()).palette.label_tertiary),
                                );
                            });
                        });
                        ui.add_space(16.0);
                        TextInput::new(&mut name)
                            .label(t!("显示名称"))
                            .placeholder(t!("例如 DeepSeek"))
                            .show(ui);
                        ui.add_space(12.0);
                        TextInput::new(&mut api_key)
                            .password(true)
                            .label("API Key")
                            .placeholder(if self.provider_existing_key.is_empty() {
                                t!("输入 API Key")
                            } else {
                                t!("留空则保留原密钥")
                            })
                            .hint(t!("仅加密保存在 Work 后端，不会写入模型目录"))
                            .show(ui);
                        ui.add_space(12.0);
                        egui::CollapsingHeader::new(t!("高级设置"))
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.add_space(6.0);
                                let base_url_hint = if self.provider_suggested_base_url.is_empty() {
                                    t!("留空使用 models.dev 默认端点").to_owned()
                                } else {
                                    format!(
                                        "{}：{}",
                                        t!("留空使用 catalog 默认"),
                                        self.provider_suggested_base_url
                                    )
                                };
                                TextInput::new(&mut base_url)
                                    .label(t!("Base URL（可选）"))
                                    .placeholder(base_url_hint.as_str())
                                    .show(ui);
                            });
                    }
                    ProviderStage::Models => {
                        ui.horizontal(|ui| {
                            if Button::ghost(t!("连接设置"))
                                .icon(Icon::ChevronLeft)
                                .show(ui)
                                .clicked()
                            {
                                back = true;
                            }
                            ui.label(format!(
                                "{} {} / {}",
                                t!("已启用"),
                                models.iter().filter(|model| model.enabled).count(),
                                models.len()
                            ));
                        });
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            TextInput::new(&mut model_filter)
                                .search(true)
                                .accessible_name(t!("搜索模型"))
                                .placeholder(t!("搜索当前 Provider 的模型"))
                                .width((ui.available_width() - 96.0).max(160.0))
                                .show(ui);
                            if Button::new(if self.provider_models_busy {
                                t!("刷新中")
                            } else {
                                t!("刷新模型")
                            })
                            .enabled(!self.provider_models_busy)
                            .show(ui)
                            .clicked()
                            {
                                refresh = true;
                            }
                        });
                        ui.add_space(8.0);
                        ScrollArea::vertical()
                            .id_salt("native-provider-models")
                            .auto_shrink([false, true])
                            .max_height(310.0)
                            .show(ui, |ui| {
                                let query = model_filter.trim().to_lowercase();
                                for model in models.iter_mut().filter(|model| {
                                    query.is_empty() || model.name.to_lowercase().contains(&query)
                                }) {
                                    crate::modules::setting_toggle(
                                        ui,
                                        &danmo_ui::theme(ui.ctx()),
                                        model.name.as_str(),
                                        "",
                                        &mut model.enabled,
                                    );
                                    ui.add_space(4.0);
                                }
                            });
                        if models.is_empty() && !self.provider_models_busy {
                            ui.label(t!("目录中没有可用模型，可在下方手动添加。"));
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            TextInput::new(&mut model_input)
                                .accessible_name(t!("手动添加模型"))
                                .placeholder(t!("手动添加模型名"))
                                .width((ui.available_width() - 72.0).max(140.0))
                                .show(ui);
                            if Button::new(t!("添加")).show(ui).clicked() {
                                let model_name = model_input.trim().to_owned();
                                if !model_name.is_empty()
                                    && !models.iter().any(|model| model.name == model_name)
                                {
                                    models.push(crate::api::ProviderModelDto {
                                        name: model_name,
                                        enabled: true,
                                        ..Default::default()
                                    });
                                    model_input.clear();
                                }
                            }
                        });
                    }
                }
                if let Some(error) = &self.provider_error {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(error)
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(danmo_ui::theme(ui.ctx()).palette.danger),
                    );
                }
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if Button::new(t!("取消"))
                        .enabled(!self.provider_auth_busy)
                        .show(ui)
                        .clicked()
                    {
                        cancel = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| match stage {
                        ProviderStage::Catalog => {}
                        ProviderStage::Connect => {
                            let valid = !name.trim().is_empty()
                                && (!api_key.trim().is_empty()
                                    || !self.provider_existing_key.is_empty());
                            if Button::primary(t!("连接"))
                                .enabled(valid && !busy)
                                .loading(self.provider_auth_busy)
                                .show(ui)
                                .clicked()
                            {
                                connect = true;
                            }
                        }
                        ProviderStage::Models => {
                            if Button::primary(t!("完成"))
                                .enabled(!busy)
                                .loading(self.provider_auth_busy)
                                .show(ui)
                                .clicked()
                            {
                                finish = true;
                            }
                        }
                    });
                });
            });
        self.provider_form = (provider, name, base_url, api_key);
        self.provider_models = models;
        self.provider_model_input = model_input;
        self.provider_search = provider_search;
        self.provider_model_filter = model_filter;
        if let Some(id) = select {
            self.select_provider(&id);
        } else if back {
            match stage {
                ProviderStage::Connect if self.provider_edit.is_none() => {
                    self.provider_stage = ProviderStage::Catalog;
                }
                ProviderStage::Connect => self.provider_stage = ProviderStage::Models,
                ProviderStage::Models => self.provider_stage = ProviderStage::Connect,
                ProviderStage::Catalog => {}
            }
        }
        if connect {
            self.save_provider_connection();
        }
        if refresh {
            self.refresh_wizard_models();
        }
        if finish {
            self.finish_provider_models();
        }
        if cancel || !open {
            self.close_provider_dialog();
        }
    }
    fn settings_general(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        crate::modules::pane_title(ui, theme, t!("外观"));
        crate::modules::section(ui, theme, t!("界面"), "", |ui| {
            crate::modules::setting_row(ui, theme, t!("语言"), "", |ui| {
                let mut locale = crate::i18n::locale();
                let options = [
                    (crate::i18n::Locale::System, t!("跟随系统")),
                    (crate::i18n::Locale::Zh, t!("中文")),
                    (crate::i18n::Locale::En, t!("英文")),
                ];
                if Select::new("native-locale", &mut locale, &options)
                    .width(120.0)
                    .show(ui)
                    .changed()
                {
                    crate::i18n::set_locale(locale);
                }
            });
            ui.add_space(12.0);
            crate::modules::setting_row(ui, theme, t!("配色方案"), "", |ui| {
                let mut scheme = self.theme_scheme;
                let options = [
                    (crate::prefs::ColorScheme::System, t!("跟随系统")),
                    (crate::prefs::ColorScheme::Light, t!("浅色")),
                    (crate::prefs::ColorScheme::Dark, t!("深色")),
                ];
                if Select::new("native-settings-scheme", &mut scheme, &options)
                    .width(160.0)
                    .show(ui)
                    .changed()
                {
                    self.set_scheme(scheme);
                }
            });
            ui.add_space(12.0);
            crate::modules::setting_row(
                ui,
                theme,
                t!("缩放"),
                t!("放大整个应用中的文字和控件。"),
                |ui| {
                    let mut percent = self.zoom_percent;
                    if Select::new("native-settings-zoom", &mut percent, &ZOOM_OPTIONS)
                        .width(120.0)
                        .show(ui)
                        .changed()
                    {
                        self.set_zoom(percent);
                    }
                },
            );
            ui.add_space(12.0);
            crate::modules::setting_row(
                ui,
                theme,
                t!("减弱动态效果"),
                t!("减弱动画效果，或跟随系统设置。"),
                |ui| {
                    let mut mode = self.reduce_motion;
                    let options = [
                        (crate::prefs::ReduceMotion::System, t!("系统")),
                        (crate::prefs::ReduceMotion::On, t!("开")),
                        (crate::prefs::ReduceMotion::Off, t!("关")),
                    ];
                    if Select::new("native-settings-reduce-motion", &mut mode, &options)
                        .width(120.0)
                        .show(ui)
                        .changed()
                    {
                        self.set_reduce_motion(mode);
                    }
                },
            );
            ui.add_space(12.0);
            let material_ready = self.material.is_some() && !crate::material::reduce_transparency();
            let material_hint = if self.material.is_none() {
                t!("当前系统不提供窗口材质，侧栏保持不透明。")
            } else if crate::material::reduce_transparency() {
                t!("系统已降低透明度，侧栏保持不透明。")
            } else {
                t!("在支持的系统上让左侧栏显示窗口材质。")
            };
            crate::modules::setting_row(ui, theme, t!("半透明侧栏"), material_hint, |ui| {
                let mut on = self.sidebar_material && material_ready;
                ui.add_enabled_ui(material_ready, |ui| {
                    if Switch::new(&mut on, t!("半透明侧栏")).show(ui).changed() {
                        self.sidebar_material = on;
                    }
                });
            });
        });
    }
    fn load_session_extras(&mut self) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        if !self.network {
            if self.session_usage.value().is_none() {
                self.session_usage.set(demo_session_usage());
            }
            if self.file_changes.value().is_none() {
                self.file_changes.set(demo_file_changes());
            }
            return;
        }
        let api = self.api.clone();
        let ctx = self.ctx.clone();
        let usage_id = id.clone();
        self.session_usage
            .ensure(&ctx, move || api.session_usage(&usage_id));
        let api = self.api.clone();
        let ctx = self.ctx.clone();
        self.file_changes
            .ensure(&ctx, move || api.session_file_changes(&id));
    }

    fn cancel_running_turn(&mut self, turn_id: String) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        if self.turn_busy {
            return;
        }
        self.turn_busy = true;
        if !self.network {
            self.turn_busy = false;
            if let Some(session) = self.sessions.iter_mut().find(|session| session.id == id) {
                session.status = "idle".to_owned();
            }
            self.activity.remove(&id);
            for turn in &mut self.turns {
                if turn.status == "running" {
                    turn.status = "cancelled".to_owned();
                }
            }
            self.toasts.success(&self.ctx, t!("已取消运行（演示数据）"));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.cancel_turn(&id, &turn_id) {
                Ok(()) => Loaded::Toast {
                    success: true,
                    message: t!("已取消运行").to_owned(),
                },
                Err(error) => Loaded::Toast {
                    success: false,
                    message: error,
                },
            };
            let _ = tx.send(message);
            if let (Ok(turns), Ok(pending)) = (api.turns(&id), api.pending(&id)) {
                let _ = tx.send(Loaded::Turns { id, turns, pending });
            }
            ctx.request_repaint();
        });
        self.turn_busy = false;
        self.refresh_sessions();
    }

    fn fork_turn(&mut self, turn_id: String, cursor: Option<String>) {
        let Some(source) = self.selected.clone() else {
            return;
        };
        if self.turn_busy {
            return;
        }
        if !self.network {
            self.toasts.success(&self.ctx, t!("已创建会话分支"));
            return;
        }
        self.turn_busy = true;
        let (api, tx, ctx) = (self.api.clone(), self.tx.clone(), self.ctx.clone());
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let command = format!("native-fork-{turn_id}-{nanos}");
        std::thread::spawn(move || {
            let result = api.fork_turn(&source, &turn_id, &command, cursor);
            let _ = tx.send(Loaded::Forked { source, result });
            ctx.request_repaint();
        });
    }

    fn resume_turn(&mut self, turn_id: String) {
        self.control_turn(turn_id, false)
    }
    fn control_turn(&mut self, turn_id: String, pause: bool) {
        let retry = !pause
            && self.latest_root_turn().is_some_and(|t| {
                t.id == turn_id
                    && matches!(
                        t.status.as_str(),
                        "failed" | "cancelled" | "canceled" | "error"
                    )
            });
        let Some(id) = self.selected.clone() else {
            return;
        };
        if self.turn_busy {
            return;
        }
        self.turn_busy = true;
        if !self.network {
            self.turn_busy = false;
            self.toasts.success(&self.ctx, t!("已继续运行（演示数据）"));
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = if pause {
                api.pause_turn(&id, &turn_id)
            } else if retry {
                api.retry_turn(&id, &turn_id)
            } else {
                api.resume_turn(&id, &turn_id)
            };
            let message = match result {
                Ok(()) => Loaded::Toast {
                    success: true,
                    message: if pause {
                        t!("已请求暂停")
                    } else if retry {
                        t!("已重试")
                    } else {
                        t!("已继续运行")
                    }
                    .to_owned(),
                },
                Err(error) => Loaded::Toast {
                    success: false,
                    message: error,
                },
            };
            let _ = tx.send(message);
            if let (Ok(turns), Ok(pending)) = (api.turns(&id), api.pending(&id)) {
                let _ = tx.send(Loaded::Turns { id, turns, pending });
            }
            ctx.request_repaint();
        });
        self.turn_busy = false;
        self.start_stream();
    }

    fn load_memories(&mut self) {
        if !self.network {
            if self.memories.value().is_none() {
                self.memories.set(demo_memories());
            }
            return;
        }
        let project = self.current_project();
        let agent = self.current().and_then(|session| session.agent_id.clone());
        let api = self.api.clone();
        let ctx = self.ctx.clone();
        self.memories.ensure(&ctx, move || {
            api.memories(project.as_deref(), agent.as_deref())
        });
    }

    fn load_tables(&mut self) {
        if !self.network {
            if self.tables.value().is_none() {
                self.tables.set(demo_tables());
            }
            if let Some(table) = &self.table_selected {
                if self.table_rows.value().is_none() {
                    self.table_rows.set(demo_table_rows(table.table.as_str()));
                }
            }
            return;
        }
        let project = self.current_project();
        let agent = self.current().and_then(|session| session.agent_id.clone());
        let api = self.api.clone();
        let ctx = self.ctx.clone();
        self.tables.ensure(&ctx, move || {
            api.tables(project.as_deref(), agent.as_deref())
        });
        if let Some(table) = &self.table_selected {
            let scope = table.scope.clone();
            let scope_id = table.scope_id.clone();
            let name = table.table.clone();
            let api = self.api.clone();
            let ctx = self.ctx.clone();
            self.table_rows
                .ensure(&ctx, move || api.table_rows(&scope, &scope_id, &name));
        }
    }

    fn memory_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        self.load_memories();
        let mut refresh = false;
        ui.horizontal(|ui| {
            panel_meta_label(
                ui,
                theme,
                t!("{} 条记忆").replace(
                    "{}",
                    &self
                        .memories
                        .value()
                        .map(|items| items.len())
                        .unwrap_or(0)
                        .to_string(),
                ),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if crate::widgets::row_action(Icon::Refresh, t!("刷新记忆"))
                    .show(ui)
                    .clicked()
                {
                    refresh = true;
                }
            });
        });
        ui.add_space(6.0);
        if refresh {
            self.memories.reset();
            self.load_memories();
        }
        if let Some(error) = self.memories.error().cloned() {
            Notice::danger(t!("读取记忆失败"))
                .body(error.as_str())
                .show(ui);
            return;
        }
        let Some(memories) = self.memories.value().cloned() else {
            if self.memories.loading() {
                for _ in 0..4 {
                    Skeleton::text().show(ui);
                    ui.add_space(6.0);
                }
            }
            return;
        };
        if memories.is_empty() {
            EmptyState::new(Icon::List, t!("还没有记忆"))
                .description(t!("Agent 通过 memory_update 写入后会出现在这里。"))
                .show(ui);
            return;
        }
        let mut delete: Option<MemoryDto> = None;
        ScrollArea::vertical()
            .id_salt("native-memory-list")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for memory in &memories {
                    egui::Frame::new()
                        .fill(theme.palette.surface_inset)
                        .corner_radius(egui::CornerRadius::same(theme.radius.card))
                        .inner_margin(Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                Badge::new(memory.scope.as_str())
                                    .tone(match memory.scope.as_str() {
                                        "user" => Tone::Accent,
                                        "project" => Tone::Success,
                                        _ => Tone::Neutral,
                                    })
                                    .bordered(false)
                                    .show(ui);
                                ui.label(
                                    RichText::new(memory.key.as_str())
                                        .font(theme.font_id(TextRole::Nav))
                                        .color(theme.palette.label_primary),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if crate::widgets::row_danger(Icon::Trash, t!("删除记忆"))
                                        .show(ui)
                                        .clicked()
                                    {
                                        self.memory_confirm = Some(memory.id.clone());
                                    }
                                });
                            });
                            let expanded_id = ui.make_persistent_id((
                                "native-memory-expanded",
                                &memory.id,
                                &memory.key,
                            ));
                            let expanded = ui
                                .data(|data| data.get_temp::<bool>(expanded_id))
                                .unwrap_or(false);
                            let needs_expand = memory.content.chars().count() > 160
                                || memory.content.lines().count() > 2;
                            let content = if expanded {
                                memory.content.clone()
                            } else {
                                crate::modules::truncate(memory.content.as_str(), 160)
                            };
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(content)
                                        .font(theme.font_id(TextRole::Body))
                                        .color(theme.palette.label_secondary),
                                )
                                .wrap(),
                            );
                            if needs_expand {
                                ui.add_space(2.0);
                                let label = if expanded {
                                    t!("收起")
                                } else {
                                    t!("展开全部")
                                };
                                if Button::new(label)
                                    .icon(if expanded {
                                        Icon::ChevronUp
                                    } else {
                                        Icon::ChevronDown
                                    })
                                    .variant(ButtonVariant::Ghost)
                                    .size(ControlSize::Small)
                                    .show(ui)
                                    .clicked()
                                {
                                    ui.data_mut(|data| data.insert_temp(expanded_id, !expanded));
                                }
                            }
                            if self.memory_confirm.as_deref() == Some(memory.id.as_str()) {
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(t!("删除这条记忆？"))
                                            .font(
                                                danmo_ui::theme(ui.ctx())
                                                    .font_id(TextRole::Caption),
                                            )
                                            .color(theme.palette.label_secondary),
                                    );
                                    if Button::new(t!("取消"))
                                        .size(ControlSize::Small)
                                        .show(ui)
                                        .clicked()
                                    {
                                        self.memory_confirm = None;
                                    }
                                    if Button::danger(t!("删除"))
                                        .size(ControlSize::Small)
                                        .show(ui)
                                        .clicked()
                                    {
                                        delete = Some(memory.clone());
                                        self.memory_confirm = None;
                                    }
                                });
                            }
                        });
                    ui.add_space(6.0);
                }
            });
        if let Some(memory) = delete {
            if !self.network {
                let mut kept = self.memories.value().cloned().unwrap_or_default();
                kept.retain(|item| item.id != memory.id);
                self.memories.set(kept);
                self.toasts.success(
                    &self.ctx,
                    t!("已删除记忆「{}」（演示数据）").replace("{}", &memory.key),
                );
                return;
            }
            let api = self.api.clone();
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            self.memories.reset();
            std::thread::spawn(move || {
                let message = match api.delete_memory(
                    memory.scope.as_str(),
                    memory.scope_id.as_str(),
                    memory.key.as_str(),
                ) {
                    Ok(()) => Loaded::Toast {
                        success: true,
                        message: t!("已删除记忆「{}」").replace("{}", &memory.key),
                    },
                    Err(error) => Loaded::Toast {
                        success: false,
                        message: error,
                    },
                };
                let _ = tx.send(message);
                ctx.request_repaint();
            });
        }
    }

    fn delete_table_row(&mut self, table: TableInfoDto, key: String) {
        if self.network {
            let api = self.api.clone();
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                let result =
                    api.delete_table_row(&table.scope, &table.scope_id, &table.table, &key);
                let message = match result {
                    Ok(()) => Loaded::Toast {
                        success: true,
                        message: crate::i18n::fill(t!("已删除行 {key}"), &[("key", key.clone())]),
                    },
                    Err(error) => Loaded::Toast {
                        success: false,
                        message: error,
                    },
                };
                let _ = tx.send(message);
                if let Ok(rows) = api.table_rows(&table.scope, &table.scope_id, &table.table) {
                    let _ = tx.send(Loaded::TableRows { rows });
                }
                ctx.request_repaint();
            });
        } else {
            if let Some(rows) = self.table_rows.value().cloned() {
                let kept: Vec<TableRowDto> =
                    rows.into_iter().filter(|row| row.key != key).collect();
                self.table_rows.set(kept);
            }
            self.toasts.success(&self.ctx, t!("已删除行（演示数据）"));
        }
    }

    fn table_row_dialog(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let Some((_table, key, json)) = self.row_editor.as_mut() else {
            return;
        };
        let ctx = ui.ctx().clone();
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        danmo_ui::widgets::Dialog::new("native-table-row-editor", t!("表格行"))
            .width(520.0)
            .show(&ctx, &mut open, |ui| {
                TextInput::new(key).label("Key").show(ui);
                ui.add_space(6.0);
                TextInput::new(json)
                    .label("Data (JSON)")
                    .multiline(10)
                    .show(ui);
                if let Some(error) = &self.row_error {
                    ui.add_space(6.0);
                    Notice::danger(t!("JSON 无效"))
                        .body(error.as_str())
                        .show(ui);
                }
                ui.add_space(12.0);
                match crate::widgets::dialog_footer(
                    ui,
                    t!("取消"),
                    t!("保存"),
                    !key.trim().is_empty(),
                    false,
                    false,
                ) {
                    crate::widgets::DialogAction::Cancel => cancel = true,
                    crate::widgets::DialogAction::Confirm => save = true,
                    crate::widgets::DialogAction::None => {}
                }
            });
        let _ = theme;
        if cancel || !open {
            self.row_editor = None;
            self.row_error = None;
        } else if save {
            let (table, key, json) = self.row_editor.clone().unwrap();
            match serde_json::from_str::<serde_json::Value>(&json) {
                Ok(data) => {
                    self.row_editor = None;
                    self.row_error = None;
                    if self.network {
                        let api = self.api.clone();
                        let tx = self.tx.clone();
                        let ctx = self.ctx.clone();
                        std::thread::spawn(move || {
                            let result = api.upsert_table_row(
                                &table.scope,
                                &table.scope_id,
                                &table.table,
                                &key,
                                data,
                            );
                            let message = match result {
                                Ok(()) => Loaded::Toast {
                                    success: true,
                                    message: crate::i18n::fill(
                                        t!("已保存行 {key}"),
                                        &[("key", key.clone())],
                                    ),
                                },
                                Err(error) => Loaded::Toast {
                                    success: false,
                                    message: error,
                                },
                            };
                            let _ = tx.send(message);
                            if let Ok(rows) =
                                api.table_rows(&table.scope, &table.scope_id, &table.table)
                            {
                                let _ = tx.send(Loaded::TableRows { rows });
                            }
                            ctx.request_repaint();
                        });
                    } else {
                        let mut rows = self.table_rows.value().cloned().unwrap_or_default();
                        if let Some(row) = rows.iter_mut().find(|row| row.key == key) {
                            row.data = data;
                        } else {
                            rows.push(TableRowDto {
                                scope: table.scope.clone(),
                                scope_id: table.scope_id.clone(),
                                table: table.table.clone(),
                                key: key.clone(),
                                data,
                                ..Default::default()
                            });
                        }
                        self.table_rows.set(rows);
                        self.toasts.success(&self.ctx, t!("已保存行（演示数据）"));
                    }
                }
                Err(error) => self.row_error = Some(error.to_string()),
            }
        }
    }

    fn tables_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        self.load_tables();
        self.table_row_dialog(ui, theme);
        let mut refresh = false;
        let mut back = false;
        let mut copy_table = false;
        let mut new_row = false;
        ui.horizontal(|ui| {
            if let Some(table) = &self.table_selected {
                if crate::widgets::row_action(Icon::ChevronLeft, t!("返回表格列表"))
                    .show(ui)
                    .clicked()
                {
                    back = true;
                }
                Badge::new(table.table.as_str()).tone(Tone::Accent).show(ui);
                Badge::new(table.scope.as_str()).bordered(false).show(ui);
            } else {
                panel_meta_label(
                    ui,
                    theme,
                    t!("{} 张表").replace(
                        "{}",
                        &self
                            .tables
                            .value()
                            .map(|items| items.len())
                            .unwrap_or(0)
                            .to_string(),
                    ),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if crate::widgets::row_action(Icon::Refresh, t!("刷新表格"))
                    .show(ui)
                    .clicked()
                {
                    refresh = true;
                }
                if self.table_selected.is_some() {
                    if crate::widgets::row_action(Icon::Copy, t!("复制表格 JSON"))
                        .show(ui)
                        .clicked()
                    {
                        copy_table = true;
                    }
                    if Button::new(t!("新建行"))
                        .icon(Icon::Plus)
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                    {
                        new_row = true;
                    }
                }
            });
        });
        ui.add_space(6.0);
        if back {
            self.table_selected = None;
            self.table_rows.reset();
            self.table_filter.clear();
            self.table_sort = None;
            self.table_row_selected = None;
            self.table_selected_key = None;
        }
        if refresh {
            self.tables.reset();
            self.table_rows.reset();
            self.table_row_selected = None;
            self.table_selected_key = None;
            self.load_tables();
        }
        if new_row {
            if let Some(table) = self.table_selected.clone() {
                self.row_editor = Some((table, String::new(), "{}".to_owned()));
            }
        }
        if copy_table {
            if let Some(rows) = self.table_rows.value() {
                let json = serde_json::Value::Array(
                    rows.iter()
                        .map(|row| {
                            serde_json::json!({
                                "key": row.key,
                                "data": row.data,
                                "updated_at": row.updated_at,
                            })
                        })
                        .collect(),
                );
                self.ctx
                    .copy_text(serde_json::to_string_pretty(&json).unwrap_or_default());
                self.toasts.success(&self.ctx, t!("已复制表格 JSON"));
            }
        }
        if self.table_selected.is_some() {
            self.table_rows_view(ui, theme);
            return;
        }
        if let Some(error) = self.tables.error().cloned() {
            Notice::danger(t!("读取表格失败"))
                .body(error.as_str())
                .show(ui);
            return;
        }
        let Some(tables) = self.tables.value().cloned() else {
            if self.tables.loading() {
                for _ in 0..4 {
                    Skeleton::text().show(ui);
                    ui.add_space(6.0);
                }
            }
            return;
        };
        if tables.is_empty() {
            EmptyState::new(Icon::Grid, t!("还没有业务表"))
                .description(t!("Agent 通过 table_upsert 写入后会出现在这里。"))
                .show(ui);
            return;
        }
        TextInput::new(&mut self.tables_filter)
            .search(true)
            .placeholder(t!("筛选表格"))
            .accessible_name(t!("筛选表格"))
            .show(ui);
        ui.add_space(6.0);
        let query = self.tables_filter.trim().to_lowercase();
        let filtered: Vec<&TableInfoDto> = tables
            .iter()
            .filter(|table| {
                query.is_empty()
                    || table.table.to_lowercase().contains(&query)
                    || table.scope.to_lowercase().contains(&query)
            })
            .collect();
        if filtered.is_empty() {
            if EmptyState::new(Icon::Search, t!("没有匹配的表"))
                .action(t!("清除筛选"))
                .show(ui)
                .is_some()
            {
                self.tables_filter.clear();
            }
            return;
        }
        let counts: Vec<String> = filtered
            .iter()
            .map(|table| t!("{} 行").replace("{}", &table.count.to_string()))
            .collect();
        let mut open: Option<TableInfoDto> = None;
        ScrollArea::vertical()
            .id_salt("native-table-list")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (table, count) in filtered.iter().zip(&counts) {
                    let response = ListRow::new(table.table.as_str())
                        .icon(Icon::Grid)
                        .badge(table.scope.as_str(), Tone::Neutral)
                        .trailing(count.as_str())
                        .show(ui);
                    if response.clicked() {
                        open = Some((*table).clone());
                    }
                    ui.add_space(4.0);
                }
            });
        if let Some(table) = open {
            self.table_selected = Some(table);
            self.table_rows.reset();
            self.table_filter.clear();
            self.table_sort = None;
            self.table_row_selected = None;
            self.table_selected_key = None;
        }
    }

    /// Schema-free rows as a real grid: union of the row keys becomes columns,
    /// headers sort, the filter matches any cell, and the selected row exposes
    /// edit / copy / delete instead of per-row chrome on every card.
    fn table_rows_view(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        if let Some(error) = self.table_rows.error().cloned() {
            Notice::danger(t!("读取表格行失败"))
                .body(error.as_str())
                .show(ui);
            return;
        }
        let Some(rows) = self.table_rows.value().cloned() else {
            if self.table_rows.loading() {
                for _ in 0..4 {
                    Skeleton::text().show(ui);
                    ui.add_space(6.0);
                }
            }
            return;
        };
        TextInput::new(&mut self.table_filter)
            .search(true)
            .placeholder(t!("筛选行"))
            .accessible_name(t!("筛选行"))
            .show(ui);
        ui.add_space(6.0);
        if rows.is_empty() {
            EmptyState::new(Icon::Grid, t!("这张表还没有行")).show(ui);
            return;
        }
        let mut fields: Vec<String> = Vec::new();
        for row in &rows {
            if let Some(object) = row.data.as_object() {
                for key in object.keys() {
                    if !fields.iter().any(|field| field == key) {
                        fields.push(key.clone());
                    }
                }
            }
        }
        let has_updated = rows.iter().any(|row| !row.updated_at.is_empty());
        let mut columns = vec![TableColumn::new("Key").width(150.0)];
        for field in &fields {
            columns.push(TableColumn::new(field.as_str()));
        }
        if has_updated {
            columns.push(TableColumn::new(t!("更新时间")).width(150.0));
        }
        let cell = |row: &TableRowDto, column: usize| -> String {
            if column == 0 {
                return row.key.clone();
            }
            if has_updated && column == columns.len() - 1 {
                return row.updated_at.clone();
            }
            match row.data.get(fields[column - 1].as_str()) {
                Some(serde_json::Value::String(text)) => text.clone(),
                Some(serde_json::Value::Null) | None => String::new(),
                Some(value) => value.to_string(),
            }
        };
        let query = self.table_filter.trim().to_lowercase();
        let mut view: Vec<usize> = (0..rows.len())
            .filter(|&index| {
                query.is_empty()
                    || (0..columns.len())
                        .any(|column| cell(&rows[index], column).to_lowercase().contains(&query))
            })
            .collect();
        if let Some((column, ascending)) = self.table_sort {
            view.sort_by(|a, b| {
                let left = cell(&rows[*a], column);
                let right = cell(&rows[*b], column);
                let ordering = match (left.parse::<f64>(), right.parse::<f64>()) {
                    (Ok(left), Ok(right)) => left
                        .partial_cmp(&right)
                        .unwrap_or(std::cmp::Ordering::Equal),
                    _ => left.cmp(&right),
                };
                if ascending {
                    ordering
                } else {
                    ordering.reverse()
                }
            });
        }
        let mut selection = self
            .table_selected_key
            .as_ref()
            .and_then(|key| view.iter().position(|&index| &rows[index].key == key));
        if selection.is_some_and(|selected| selected >= view.len()) {
            selection = None;
        }
        if let Some(selected) = selection {
            let row = &rows[view[selected]];
            let mut edit = false;
            let mut copy = false;
            let mut delete = false;
            ui.horizontal(|ui| {
                Badge::new(row.key.as_str())
                    .tone(Tone::Accent)
                    .bordered(false)
                    .show(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if crate::widgets::row_danger(Icon::Trash, t!("删除行"))
                        .show(ui)
                        .clicked()
                    {
                        delete = true;
                    }
                    if crate::widgets::row_action(Icon::Copy, t!("复制行 JSON"))
                        .show(ui)
                        .clicked()
                    {
                        copy = true;
                    }
                    if crate::widgets::row_action(Icon::Code, t!("编辑行"))
                        .show(ui)
                        .clicked()
                    {
                        edit = true;
                    }
                });
            });
            ui.add_space(6.0);
            let table = self.table_selected.clone().expect("table selected");
            if edit {
                self.row_editor = Some((
                    table.clone(),
                    row.key.clone(),
                    serde_json::to_string_pretty(&row.data).unwrap_or_default(),
                ));
            }
            if copy {
                let json = serde_json::to_string_pretty(&row.data).unwrap_or_default();
                self.ctx.copy_text(json);
                self.toasts.success(&self.ctx, t!("已复制行 JSON"));
            }
            if delete {
                self.row_delete = Some((table, row.key.clone()));
            }
        }
        if let Some((table, key)) = self.row_delete.clone() {
            let mut cancel = false;
            let mut confirm = false;
            egui::Frame::new()
                .fill(theme.palette.surface_inset)
                .stroke(egui::Stroke::new(1.0, theme.palette.danger))
                .corner_radius(egui::CornerRadius::same(theme.radius.card))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(format!("{} {key}", t!("删除行")))
                            .font(theme.font_id(TextRole::Caption))
                            .strong()
                            .color(theme.palette.label_primary),
                    );
                    ui.label(
                        RichText::new(t!("删除后不可恢复。"))
                            .font(theme.font_id(TextRole::Caption))
                            .color(theme.palette.label_secondary),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if Button::new(t!("取消"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            cancel = true;
                        }
                        if Button::danger(t!("删除"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            confirm = true;
                        }
                    });
                });
            ui.add_space(6.0);
            if cancel {
                self.row_delete = None;
            }
            if confirm {
                self.row_delete = None;
                self.table_row_selected = None;
                self.table_selected_key = None;
                self.delete_table_row(table, key);
            }
        }
        if view.is_empty() {
            if EmptyState::new(Icon::Search, t!("没有匹配的行"))
                .action(t!("清除筛选"))
                .show(ui)
                .is_some()
            {
                self.table_filter.clear();
            }
            return;
        }
        let cells: Vec<Vec<String>> = view
            .iter()
            .map(|&index| {
                (0..columns.len())
                    .map(|column| cell(&rows[index], column))
                    .collect()
            })
            .collect();
        let min_width = 150.0 + if has_updated { 150.0 } else { 0.0 } + 120.0 * fields.len() as f32;
        let mut sort = self.table_sort;
        Table::new("native-table-grid", &columns, view.len())
            .row_height(30.0)
            .max_height((ui.available_height() - 64.0).max(120.0))
            .min_width(min_width)
            .selection(&mut selection)
            .sort(&mut sort)
            .show(ui, |ui, row, column| {
                let text = &cells[row][column];
                if text.is_empty() {
                    ui.add(
                        egui::Label::new(
                            RichText::new("—")
                                .font(theme.font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                        )
                        .truncate()
                        .selectable(false),
                    );
                    return;
                }
                let (font, color) = if column == 0 {
                    (
                        theme.font_id(TextRole::Caption),
                        theme.palette.label_primary,
                    )
                } else if has_updated && column == columns.len() - 1 {
                    (
                        theme.font_id(TextRole::Caption),
                        theme.palette.label_tertiary,
                    )
                } else {
                    (theme.font_id(TextRole::Body), theme.palette.label_secondary)
                };
                let mut rich = RichText::new(text.as_str()).font(font).color(color);
                if column == 0 {
                    rich = rich.strong();
                }
                ui.add(egui::Label::new(rich).truncate().selectable(false))
                    .on_hover_text(crate::modules::truncate(text.as_str(), 400));
            });
        self.table_row_selected = selection;
        self.table_selected_key = selection.map(|selected| rows[view[selected]].key.clone());
        self.table_sort = sort;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(
                    t!("显示 {} / {} 行")
                        .replace("{}", &view.len().to_string())
                        .replace("{}", &rows.len().to_string()),
                )
                .font(theme.font_id(TextRole::Caption))
                .color(theme.palette.label_tertiary),
            );
            ui.label(
                RichText::new(t!("点击表头排序"))
                    .font(theme.font_id(TextRole::Caption))
                    .color(theme.palette.label_tertiary),
            );
        });
    }

    /// Session inspector: overview, usage & context, turn/tool health, file
    /// changes, AI review, queue and connection — actionable, not decorative.
    fn inspector_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) -> Option<PendingUiAction> {
        let session = self.current().cloned();
        let mut pending_action = None;
        Inspector::new(t!("会话检查器"))
            .subtitle(
                session
                    .as_ref()
                    .map(Self::session_title)
                    .unwrap_or(t!("未选择")),
            )
            .show(ui, |ui| {
                ScrollArea::vertical()
                    .id_salt("native-inspector")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        inspector_section(ui, "overview", t!("概览"), |ui| {
                            let Some(session) = &session else {
                                inspector_empty(ui, t!("选择一个会话查看详情。"));
                                return;
                            };
                            ui.horizontal(|ui| {
                                Badge::new(status_label(&session.status))
                                    .tone(match session.status.as_str() {
                                        "running" => Tone::Accent,
                                        "completed" => Tone::Success,
                                        "failed" | "error" => Tone::Danger,
                                        _ => Tone::Neutral,
                                    })
                                    .bordered(false)
                                    .show(ui);
                                if session.plan_mode {
                                    Badge::new(t!("计划"))
                                        .tone(Tone::Accent)
                                        .bordered(false)
                                        .show(ui);
                                }
                            });
                            ui.add_space(6.0);
                            let agent = session
                                .agent_id
                                .as_deref()
                                .map(|id| {
                                    self.agents
                                        .iter()
                                        .find(|agent| agent.id == id)
                                        .map(|agent| agent.name.clone())
                                        .unwrap_or_else(|| id.to_owned())
                                })
                                .unwrap_or_else(|| "—".to_owned());
                            inspector_kv(ui, "Agent", &agent);
                            let model = session
                                .model_id
                                .as_deref()
                                .map(|model| {
                                    let (base, effort) = split_model_effort(model);
                                    match effort {
                                        Some(effort) => format!("{base} · {effort}"),
                                        None => base,
                                    }
                                })
                                .unwrap_or_else(|| "—".to_owned());
                            inspector_kv(ui, t!("模型"), &model);
                            let project = session
                                .project_id
                                .as_deref()
                                .map(|id| self.project_label(id))
                                .unwrap_or_else(|| "—".to_owned());
                            let branch = self
                                .git_branches
                                .value()
                                .map(|branches| branches.current.clone())
                                .filter(|branch| !branch.is_empty());
                            inspector_kv(
                                ui,
                                t!("项目"),
                                &match branch {
                                    Some(branch) => format!("{project} · {branch}"),
                                    None => project,
                                },
                            );
                            inspector_kv(
                                ui,
                                t!("更新"),
                                &relative_time(session.updated_at.as_deref()),
                            );
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(session.id.as_str())
                                            .font(theme.font_id(TextRole::MonoSmall))
                                            .color(theme.palette.label_tertiary),
                                    )
                                    .truncate(),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if crate::widgets::row_action(Icon::Copy, t!("复制会话 ID"))
                                        .show(ui)
                                        .clicked()
                                    {
                                        self.ctx.copy_text(session.id.clone());
                                        self.toasts.success(&self.ctx, t!("已复制会话 ID"));
                                    }
                                });
                            });
                        });
                        inspector_section(ui, "usage", t!("用量与上下文"), |ui| {
                            let Some(usage) = self.session_usage.value().cloned() else {
                                inspector_empty(ui, t!("暂无用量统计。"));
                                return;
                            };
                            let summary = usage.summary.clone();
                            if summary.total_tokens <= 0
                                && summary.prompt_tokens <= 0
                                && summary.call_count <= 0
                            {
                                inspector_empty(ui, t!("暂无用量统计。"));
                                return;
                            }
                            let cache_read = if summary.cache_read_tokens > 0 {
                                summary.cache_read_tokens
                            } else {
                                usage.turns.iter().map(|row| row.cache_read_tokens).sum()
                            };
                            let cache_creation = if summary.cache_creation_tokens > 0 {
                                summary.cache_creation_tokens
                            } else {
                                usage
                                    .turns
                                    .iter()
                                    .map(|row| row.cache_creation_tokens)
                                    .sum()
                            };
                            let hit = cache_hit_percent_for_counts(
                                summary.prompt_tokens,
                                cache_read,
                                cache_creation,
                            );
                            let turns = if summary.turn_count > 0 {
                                summary.turn_count
                            } else {
                                usage.turns.len() as i64
                            };
                            let model = session.as_ref().and_then(|item| item.model_id.clone());
                            let window = self.model_context_window(model.as_deref().unwrap_or(""));
                            let latest = self.latest_prompt_tokens(&summary);
                            let percent = if window > 0 {
                                ((latest as f64 / window as f64) * 100.0).round() as i64
                            } else {
                                0
                            };
                            inspector_kv(
                                ui,
                                t!("总 Tokens"),
                                &crate::modules::format_compact(summary.total_tokens),
                            );
                            inspector_kv(
                                ui,
                                t!("输入 / 输出"),
                                &format!(
                                    "{} / {}",
                                    crate::modules::format_compact(summary.prompt_tokens),
                                    crate::modules::format_compact(summary.completion_tokens)
                                ),
                            );
                            inspector_kv(
                                ui,
                                t!("缓存命中率"),
                                &hit.map(|value| format!("{value}%"))
                                    .unwrap_or_else(|| "—".to_owned()),
                            );
                            if cache_read > 0 {
                                inspector_kv(
                                    ui,
                                    t!("缓存读取"),
                                    &crate::modules::format_compact(cache_read),
                                );
                            }
                            if cache_creation > 0 {
                                inspector_kv(
                                    ui,
                                    t!("缓存写入"),
                                    &crate::modules::format_compact(cache_creation),
                                );
                            }
                            inspector_kv(
                                ui,
                                t!("调用 / 回合"),
                                &format!("{} / {}", summary.call_count, turns),
                            );
                            if summary.avg_turn_tokens > 0 {
                                inspector_kv(
                                    ui,
                                    t!("平均每回合"),
                                    &crate::modules::format_compact(summary.avg_turn_tokens),
                                );
                            }
                            if summary.max_prompt_tokens > 0 {
                                inspector_kv(
                                    ui,
                                    t!("峰值输入"),
                                    &crate::modules::format_compact(summary.max_prompt_tokens),
                                );
                            }
                            inspector_kv(
                                ui,
                                t!("上下文"),
                                &format!(
                                    "{} / {} · {}%",
                                    crate::modules::format_compact(latest),
                                    crate::modules::format_compact(window),
                                    percent
                                ),
                            );
                            let series: Vec<f64> = usage
                                .turns
                                .iter()
                                .rev()
                                .take(24)
                                .rev()
                                .map(|row| row.total_tokens as f64)
                                .collect();
                            if series.len() > 1 {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(t!("每回合 Tokens"))
                                        .font(theme.font_id(TextRole::Caption))
                                        .color(theme.palette.label_tertiary),
                                );
                                ui.add_space(2.0);
                                Sparkline::new(&series)
                                    .size(ui.available_width(), 28.0)
                                    .show(ui);
                            }
                            if !usage.turns.is_empty() {
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(t!("每回合用量"))
                                        .font(theme.font_id(TextRole::Caption))
                                        .color(theme.palette.label_tertiary),
                                );
                                ui.add_space(2.0);
                                ScrollArea::vertical()
                                    .id_salt("native-usage-turns")
                                    .max_height(168.0)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        let events = &self.events;
                                        for (index, row) in usage.turns.iter().enumerate() {
                                            let elapsed = duration_for_turn(events, &row.ref_id);
                                            let (rect, response) = ui.allocate_exact_size(
                                                egui::Vec2::new(ui.available_width(), 24.0),
                                                egui::Sense::hover(),
                                            );
                                            if response.hovered() {
                                                ui.painter().rect_filled(
                                                    rect,
                                                    egui::CornerRadius::same(theme.radius.button),
                                                    theme.palette.surface_inset,
                                                );
                                            }
                                            let mut label = format!("{} {}", t!("回合"), index + 1);
                                            if let Some(seconds) = elapsed {
                                                label
                                                    .push_str(&format!(" · {}", duration(seconds)));
                                            }
                                            let row_hit = cache_hit_percent_for_counts(
                                                row.prompt_tokens,
                                                row.cache_read_tokens,
                                                row.cache_creation_tokens,
                                            );
                                            let value = match row_hit {
                                                Some(percent) => format!(
                                                    "{} · {} {}%",
                                                    crate::modules::format_compact(
                                                        row.total_tokens
                                                    ),
                                                    t!("缓存"),
                                                    percent
                                                ),
                                                None => {
                                                    crate::modules::format_compact(row.total_tokens)
                                                }
                                            };
                                            let painter = ui.painter();
                                            painter.text(
                                                egui::Pos2::new(rect.left() + 6.0, rect.center().y),
                                                egui::Align2::LEFT_CENTER,
                                                label,
                                                theme.font_id(TextRole::Caption),
                                                theme.palette.label_secondary,
                                            );
                                            painter.text(
                                                egui::Pos2::new(
                                                    rect.right() - 6.0,
                                                    rect.center().y,
                                                ),
                                                egui::Align2::RIGHT_CENTER,
                                                value,
                                                theme.font_id(TextRole::Caption),
                                                theme.palette.label_tertiary,
                                            );
                                            let mut detail =
                                                format!("{}: {}", t!("回合"), row.ref_id);
                                            if !row.model.is_empty() {
                                                detail.push_str(&format!(
                                                    "\n{}: {}",
                                                    t!("模型"),
                                                    row.model
                                                ));
                                            }
                                            if !row.agent_id.is_empty() {
                                                detail.push_str(&format!(
                                                    "\nAgent: {}",
                                                    row.agent_id
                                                ));
                                            }
                                            if row.cache_creation_tokens > 0 {
                                                detail.push_str(&format!(
                                                    "\n{}: {}",
                                                    t!("缓存写入"),
                                                    crate::modules::format_compact(
                                                        row.cache_creation_tokens
                                                    )
                                                ));
                                            }
                                            if let Some(seconds) = elapsed {
                                                detail.push_str(&format!(
                                                    "\n{}: {}",
                                                    t!("耗时"),
                                                    duration(seconds)
                                                ));
                                            }
                                            if !row.updated_at.is_empty() {
                                                detail.push_str(&format!(
                                                    "\n{}: {}",
                                                    t!("时间"),
                                                    row.updated_at
                                                ));
                                            }
                                            response.on_hover_text(detail);
                                        }
                                    });
                                let mut by_model: Vec<(String, i64)> = Vec::new();
                                let mut by_agent: Vec<(String, i64)> = Vec::new();
                                for row in &usage.turns {
                                    if !row.model.is_empty() {
                                        push_usage_total(
                                            &mut by_model,
                                            &row.model,
                                            row.total_tokens,
                                        );
                                    }
                                    if !row.agent_id.is_empty() {
                                        push_usage_total(
                                            &mut by_agent,
                                            &row.agent_id,
                                            row.total_tokens,
                                        );
                                    }
                                }
                                by_model.sort_by_key(|a| std::cmp::Reverse(a.1));
                                by_agent.sort_by_key(|a| std::cmp::Reverse(a.1));
                                if !by_model.is_empty() || !by_agent.is_empty() {
                                    ui.add_space(6.0);
                                    if !by_model.is_empty() {
                                        inspector_kv(
                                            ui,
                                            t!("按模型"),
                                            &by_model
                                                .iter()
                                                .map(|(name, total)| {
                                                    format!(
                                                        "{} {}",
                                                        name,
                                                        crate::modules::format_compact(*total)
                                                    )
                                                })
                                                .collect::<Vec<_>>()
                                                .join(" · "),
                                        );
                                    }
                                    if !by_agent.is_empty() {
                                        inspector_kv(
                                            ui,
                                            t!("按 Agent"),
                                            &by_agent
                                                .iter()
                                                .map(|(name, total)| {
                                                    format!(
                                                        "{} {}",
                                                        name,
                                                        crate::modules::format_compact(*total)
                                                    )
                                                })
                                                .collect::<Vec<_>>()
                                                .join(" · "),
                                        );
                                    }
                                }
                            }
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if let Some(model) =
                                    session.as_ref().and_then(|s| s.model_id.clone())
                                {
                                    if Button::new(t!("模型下钻"))
                                        .size(ControlSize::Small)
                                        .show(ui)
                                        .clicked()
                                    {
                                        self.modules.usage.preset_drill("model", &model);
                                        self.open_module(Module::Usage);
                                    }
                                }
                                if let Some(agent) =
                                    session.as_ref().and_then(|s| s.agent_id.clone())
                                {
                                    if Button::new(t!("Agent 下钻"))
                                        .size(ControlSize::Small)
                                        .show(ui)
                                        .clicked()
                                    {
                                        self.modules.usage.preset_drill("agent", &agent);
                                        self.open_module(Module::Usage);
                                    }
                                }
                            });
                        });
                        inspector_section_default(
                            ui,
                            "health",
                            t!("回合与工具"),
                            false,
                            |ui| {
                                let completed = self
                                    .turns
                                    .iter()
                                    .filter(|turn| turn.status == "completed")
                                    .count();
                                let running = self
                                    .turns
                                    .iter()
                                    .filter(|turn| turn.status == "running")
                                    .count();
                                let failed = self
                                    .turns
                                    .iter()
                                    .filter(|turn| {
                                        turn.status == "failed" || turn.status == "error"
                                    })
                                    .count();
                                ui.horizontal_wrapped(|ui| {
                                    Badge::new(format!("{} {}", t!("完成"), completed))
                                        .tone(Tone::Success)
                                        .bordered(false)
                                        .show(ui);
                                    if running > 0 {
                                        Badge::new(format!("{} {}", t!("进行"), running))
                                            .tone(Tone::Accent)
                                            .bordered(false)
                                            .show(ui);
                                    }
                                    if failed > 0 {
                                        Badge::new(format!("{} {}", t!("失败"), failed))
                                            .tone(Tone::Danger)
                                            .bordered(false)
                                            .show(ui);
                                    }
                                });
                                ui.add_space(6.0);
                                let mut durations: Vec<i64> = Vec::new();
                                for turn in &self.turns {
                                    let times: Vec<i64> = self
                                        .events
                                        .iter()
                                        .filter(|event| {
                                            event.turn_id.as_deref() == Some(turn.id.as_str())
                                        })
                                        .filter_map(|event| {
                                            event
                                                .created_at
                                                .as_deref()
                                                .and_then(crate::trajectory::parse_ms)
                                        })
                                        .collect();
                                    if let (Some(first), Some(last)) =
                                        (times.iter().min(), times.iter().max())
                                    {
                                        if last > first {
                                            durations.push(last - first);
                                        }
                                    }
                                }
                                if !durations.is_empty() {
                                    let total: i64 = durations.iter().sum();
                                    let avg = total / durations.len() as i64;
                                    inspector_kv(
                                        ui,
                                        t!("平均回合"),
                                        &format!("{:.1}s", avg as f64 / 1000.0),
                                    );
                                    inspector_kv(
                                        ui,
                                        t!("累计时长"),
                                        &format!("{:.1}s", total as f64 / 1000.0),
                                    );
                                }
                                let mut tools: Vec<(String, usize)> = Vec::new();
                                for event in &self.events {
                                    if event.kind != "tool.completed" {
                                        continue;
                                    }
                                    let name = tool_name(event);
                                    if crate::plan::is_plan_tool(event) || name.is_empty() {
                                        continue;
                                    }
                                    match tools.iter_mut().find(|(tool, _)| *tool == name) {
                                        Some((_, count)) => *count += 1,
                                        None => tools.push((name, 1)),
                                    }
                                }
                                tools.sort_by_key(|tool| std::cmp::Reverse(tool.1));
                                if !tools.is_empty() {
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(t!("工具调用"))
                                            .font(theme.font_id(TextRole::Caption))
                                            .color(theme.palette.label_tertiary),
                                    );
                                    ui.add_space(2.0);
                                    let max = tools[0].1.max(1) as f32;
                                    for (name, count) in tools.iter().take(5) {
                                        ui.horizontal(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(name.as_str())
                                                        .font(theme.font_id(TextRole::MonoSmall))
                                                        .color(theme.palette.label_secondary),
                                                )
                                                .truncate(),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(count.to_string())
                                                            .font(
                                                                theme.font_id(TextRole::MonoSmall),
                                                            )
                                                            .color(theme.palette.label_tertiary),
                                                    );
                                                    let (bar, _) = ui.allocate_exact_size(
                                                        egui::vec2(48.0, 4.0),
                                                        egui::Sense::hover(),
                                                    );
                                                    ui.painter().rect_filled(
                                                        bar,
                                                        2.0,
                                                        theme.palette.surface_inset,
                                                    );
                                                    ui.painter().rect_filled(
                                                        egui::Rect::from_min_size(
                                                            bar.min,
                                                            egui::vec2(
                                                                48.0 * (*count as f32 / max),
                                                                4.0,
                                                            ),
                                                        ),
                                                        2.0,
                                                        theme.palette.accent,
                                                    );
                                                },
                                            );
                                        });
                                        ui.add_space(2.0);
                                    }
                                }
                            },
                        );
                        inspector_section(ui, "file-changes", t!("文件变更"), |ui| {
                            let changes = self.file_changes.value().cloned().unwrap_or_default();
                            if changes.is_empty() {
                                inspector_empty(ui, t!("本会话还没有文件写入。"));
                                return;
                            }
                            let creates = changes.iter().filter(|c| c.op == "create").count();
                            let deletes = changes.iter().filter(|c| c.op == "delete").count();
                            let edits = changes.len() - creates - deletes;
                            ui.horizontal_wrapped(|ui| {
                                Badge::new(format!("{} {}", t!("新建"), creates))
                                    .tone(Tone::Success)
                                    .bordered(false)
                                    .show(ui);
                                Badge::new(format!("{} {}", t!("修改"), edits))
                                    .tone(Tone::Warning)
                                    .bordered(false)
                                    .show(ui);
                                if deletes > 0 {
                                    Badge::new(format!("{} {}", t!("删除"), deletes))
                                        .tone(Tone::Danger)
                                        .bordered(false)
                                        .show(ui);
                                }
                            });
                            ui.add_space(6.0);
                            for change in changes.iter().take(8) {
                                let response = ListRow::new(change.path.as_str())
                                    .icon(
                                        danmo_ui::document::DocumentKind::from_path(&change.path)
                                            .icon(),
                                    )
                                    .badge(
                                        change.op.as_str(),
                                        match change.op.as_str() {
                                            "create" => Tone::Success,
                                            "delete" => Tone::Danger,
                                            _ => Tone::Warning,
                                        },
                                    )
                                    .show(ui);
                                if response.clicked() {
                                    self.reveal_file(&change.path);
                                }
                                ui.add_space(2.0);
                            }
                        });
                        inspector_section_default(ui, "ai-review", t!("AI 审查"), false, |ui| {
                            let changes = self.file_changes.value().cloned().unwrap_or_default();
                            if changes.is_empty() {
                                inspector_empty(ui, t!("本会话还没有文件写入可供审查。"));
                                return;
                            }
                            for change in changes.iter().take(8) {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(crate::modules::truncate(
                                            change.path.as_str(),
                                            26,
                                        ))
                                        .font(theme.font_id(TextRole::Caption))
                                        .color(theme.palette.label_secondary),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if crate::widgets::row_action(Icon::Refresh, t!("还原"))
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.ai_revert(
                                                change.turn_id.clone(),
                                                change.path.clone(),
                                            );
                                        }
                                        if crate::widgets::row_action(Icon::Check, t!("接受"))
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.ai_apply(
                                                change.turn_id.clone(),
                                                change.path.clone(),
                                            );
                                        }
                                        if crate::widgets::row_action(Icon::Code, t!("查看 diff"))
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.ai_show_diff(
                                                change.turn_id.clone(),
                                                change.path.clone(),
                                            );
                                        }
                                    });
                                });
                                ui.add_space(2.0);
                            }
                        });
                        inspector_section_default(
                            ui,
                            "pending",
                            t!("待发送队列"),
                            false,
                            |ui| {
                                ui.horizontal(|ui| {
                                    Badge::new(self.pending.len().to_string()).show(ui);
                                    if !self.pending.is_empty()
                                        && Button::danger(t!("清空"))
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                    {
                                        pending_action = Some(PendingUiAction::Clear);
                                    }
                                });
                                if self.pending.is_empty() {
                                    inspector_empty(
                                        ui,
                                        t!("队列为空；运行中或等待审批时，Composer 可「排队」。"),
                                    );
                                    return;
                                }
                                for item in &self.pending {
                                    let busy = self.pending_busy.contains(&item.id);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(crate::modules::truncate(
                                                item.content.as_str(),
                                                26,
                                            ))
                                            .font(theme.font_id(TextRole::Caption))
                                            .color(theme.palette.label_secondary),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if busy {
                                                    Spinner::new().show(ui);
                                                }
                                                if crate::widgets::row_danger(
                                                    Icon::Trash,
                                                    t!("删除"),
                                                )
                                                .enabled(!busy)
                                                .show(ui)
                                                .clicked()
                                                {
                                                    pending_action =
                                                        Some(PendingUiAction::Delete {
                                                            id: item.id.clone(),
                                                        });
                                                }
                                                if item.status == "queued"
                                                    && crate::widgets::row_action(
                                                        Icon::ArrowUp,
                                                        t!("插队"),
                                                    )
                                                    .enabled(!busy)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    pending_action = Some(PendingUiAction::Steer {
                                                        id: item.id.clone(),
                                                    });
                                                }
                                                Badge::new(item.status.as_str())
                                                    .bordered(false)
                                                    .show(ui);
                                            },
                                        );
                                    });
                                    ui.add_space(2.0);
                                }
                            },
                        );
                        inspector_section_default(ui, "conn", t!("连接"), false, |ui| {
                            inspector_kv(ui, t!("后端"), self.api.base());
                            inspector_kv(ui, t!("事件"), &self.events.len().to_string());
                            inspector_kv(
                                ui,
                                t!("最近事件"),
                                &relative_time(
                                    self.events
                                        .last()
                                        .and_then(|event| event.created_at.as_deref()),
                                ),
                            );
                        });
                    });
            });
        pending_action
    }

    /// Computer desktop in use: a computer tool call is running, or the turn
    /// is running and has already driven the desktop.
    fn computer_activity(&self) -> bool {
        let mut seen = false;
        let mut running = false;
        for event in &self.events {
            let name = event
                .payload
                .get("name")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            if name != "computer" {
                continue;
            }
            if event.kind == "tool.running" {
                seen = true;
                running = true;
            }
            if event.kind == "tool.completed" || event.kind == "tool.error" {
                seen = true;
                running = false;
            }
        }
        running || (seen && self.turns.iter().any(|turn| turn.status == "running"))
    }

    /// Browser page alive: browser activity newer than the last browser_close.
    fn browser_activity(&self) -> bool {
        let mut active = false;
        for event in &self.events {
            let name = event
                .payload
                .get("name")
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            if event.kind == "tool.running"
                && matches!(
                    name,
                    "browser_navigate" | "browser_act" | "browser_snapshot" | "browser_screenshot"
                )
            {
                active = true;
            }
            if name == "browser_close"
                && (event.kind == "tool.completed" || event.kind == "tool.error")
            {
                active = false;
            }
        }
        active
    }

    /// Plan artifact session-wide; todos fall back to the active turn's latest
    /// todowrite, exactly like the reference Plan panel.
    fn plan_doc_resolved(&self) -> Option<crate::plan::PlanDoc> {
        let mut doc = crate::plan::from_events(&self.events)?;
        if doc.todos.is_empty() {
            let turn = self
                .turns
                .iter()
                .rev()
                .find(|turn| !turn.nested && turn.status == "running")
                .or_else(|| self.turns.iter().rev().find(|turn| !turn.nested))
                .map(|turn| turn.id.clone());
            doc.todos = crate::plan::latest_todowrite(&self.events, turn.as_deref());
        }
        Some(doc)
    }

    /// Whether the selected session has a live turn (used by the Plan panel
    /// to show live progress instead of an Execute action).
    fn selected_session_running(&self) -> bool {
        self.selected.as_ref().is_some_and(|id| {
            self.activity
                .get(id)
                .and_then(|activity| activity.running_turn_id.as_ref())
                .is_some()
        }) || self
            .turns
            .iter()
            .any(|turn| !turn.nested && turn.status == "running")
    }

    /// Toggle Plan Mode on the selected session (local state + persisted flag).
    fn set_plan_mode(&mut self, plan: bool) {
        if self.plan_mode == plan {
            return;
        }
        self.plan_mode = plan;
        if let Some(id) = self.selected.clone() {
            if self.network {
                let api = self.api.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let _ = api.patch_session(&id, serde_json::json!({ "planMode": plan }));
                    ctx.request_repaint();
                });
            }
        }
    }

    fn terminal_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let Some(project) = self.current_project() else {
            Notice::info(t!("终端需要项目"))
                .body(t!("当前会话没有关联项目。"))
                .show(ui);
            return;
        };
        if !self.terminal_bound {
            self.terminal_bound = true;
            self.terminal.bind_context(ui.ctx());
        }
        if self.network {
            if !self.terminal.connected && self.terminal.idle() {
                let dir = self
                    .projects
                    .iter()
                    .find(|candidate| candidate.id == project)
                    .map(|candidate| candidate.directory.clone())
                    .unwrap_or_else(|| self.project_directory.clone());
                self.terminal.connect(dir);
            }
            self.terminal.poll();
        } else if !self.terminal_demo_seeded {
            self.terminal_demo_seeded = true;
            self.terminal
                .feed("$ cargo test --workspace\r\n\x1b[32mtest result: ok\x1b[0m\r\n$ ");
        }

        let focus_id = ui.make_persistent_id("native-terminal-focus");
        let focused = ui.memory(|memory| memory.has_focus(focus_id));
        let at_bottom = self.terminal.at_bottom();
        // Fit the PTY to the panel using mono cell metrics over the space left
        // after chrome, so shell output wraps at the real panel width.
        let font = theme.font_id(TextRole::MonoSmall);

        let mut reconnect = false;
        let mut clear = false;
        let mut copy = false;
        let mut interrupt = false;
        let mut toggle_find = false;
        ui.horizontal(|ui| {
            Badge::new(if self.terminal.connected {
                t!("已连接")
            } else {
                t!("未连接")
            })
            .tone(if self.terminal.connected {
                Tone::Success
            } else {
                Tone::Neutral
            })
            .bordered(false)
            .show(ui);
            if !focused {
                ui.label(
                    RichText::new(t!("点击终端直接输入"))
                        .font(theme.font_id(TextRole::Caption))
                        .color(theme.palette.label_tertiary),
                );
            }
            let caption = self
                .terminal
                .title()
                .unwrap_or_else(|| self.project_directory.clone());
            if !caption.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(caption)
                            .font(theme.font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    )
                    .truncate(),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if crate::widgets::row_action(Icon::Refresh, t!("重连"))
                    .show(ui)
                    .clicked()
                {
                    reconnect = true;
                }
                if Button::new(t!("清屏"))
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    clear = true;
                }
                if crate::widgets::row_action(Icon::Stop, t!("中断 (Ctrl+C)"))
                    .enabled(self.terminal.connected)
                    .show(ui)
                    .clicked()
                {
                    interrupt = true;
                }
                if crate::widgets::row_action(Icon::Copy, t!("复制输出"))
                    .show(ui)
                    .clicked()
                {
                    copy = true;
                }
                if !at_bottom
                    && crate::widgets::row_action(Icon::ArrowDown, t!("回到底部"))
                        .show(ui)
                        .clicked()
                {
                    self.terminal.scroll_to_bottom();
                }
                if crate::widgets::row_action(Icon::Search, t!("查找输出"))
                    .selected(self.terminal_find_open)
                    .show(ui)
                    .clicked()
                {
                    toggle_find = true;
                }
            });
        });
        if clear {
            self.terminal.clear();
        }
        if reconnect {
            self.terminal.disconnect();
        }
        if copy {
            self.ctx.copy_text(self.terminal.output_text());
            self.toasts.success(&self.ctx, t!("已复制终端输出"));
        }
        if interrupt {
            self.terminal.send_input("\x03");
        }
        if toggle_find {
            self.terminal_find_open = !self.terminal_find_open;
            self.terminal_find_active = 0;
        }
        if let Some(error) = self.terminal.error.clone() {
            ui.add_space(6.0);
            Notice::danger(t!("终端不可用"))
                .body(error.as_str())
                .show(ui);
        }

        let query = if self.terminal_find_open {
            self.terminal_find.trim().to_lowercase()
        } else {
            String::new()
        };
        let matches = self.terminal.find_matches(&query);
        if self.terminal_find_active >= matches.len() {
            self.terminal_find_active = 0;
        }
        if self.terminal_find_open {
            ui.add_space(6.0);
            let mut prev = false;
            let mut next = false;
            let mut close = false;
            field_row(
                ui,
                |ui| {
                    TextInput::new(&mut self.terminal_find)
                        .search(true)
                        .placeholder(t!("查找输出"))
                        .accessible_name(t!("查找输出"))
                        .show(ui)
                },
                |ui| {
                    ui.horizontal(|ui| {
                        if crate::widgets::row_action(Icon::Close, t!("关闭查找"))
                            .show(ui)
                            .clicked()
                        {
                            close = true;
                        }
                        if crate::widgets::row_action(Icon::ArrowDown, t!("下一处匹配"))
                            .enabled(!matches.is_empty())
                            .show(ui)
                            .clicked()
                        {
                            next = true;
                        }
                        if crate::widgets::row_action(Icon::ArrowUp, t!("上一处匹配"))
                            .enabled(!matches.is_empty())
                            .show(ui)
                            .clicked()
                        {
                            prev = true;
                        }
                        if !query.is_empty() {
                            Badge::new(if matches.is_empty() {
                                t!("无匹配").to_owned()
                            } else {
                                format!("{} {}", matches.len(), t!("处匹配"))
                            })
                            .tone(if matches.is_empty() {
                                Tone::Warning
                            } else {
                                Tone::Accent
                            })
                            .bordered(false)
                            .show(ui);
                        }
                    });
                },
            );
            if prev && !matches.is_empty() {
                self.terminal_find_active = if self.terminal_find_active == 0 {
                    matches.len() - 1
                } else {
                    self.terminal_find_active - 1
                };
                self.terminal_scroll_to = Some(matches[self.terminal_find_active]);
            }
            if next && !matches.is_empty() {
                self.terminal_find_active = (self.terminal_find_active + 1) % matches.len();
                self.terminal_scroll_to = Some(matches[self.terminal_find_active]);
            }
            if close {
                self.terminal_find_open = false;
            }
        }
        ui.add_space(6.0);
        let term_rect = if self.terminal.is_empty() {
            EmptyState::new(Icon::Terminal, t!("等待终端输出"))
                .description(t!("连接项目 shell 后，输出会显示在这里。"))
                .show(ui);
            ui.min_rect()
        } else {
            if let Some(line) = self.terminal_scroll_to.take() {
                self.terminal.scroll_to_line(line);
            }
            self.terminal.render(ui, focused, &font, &query)
        };
        // Direct typing: click the terminal to focus it, then keys go to the
        // PTY like a real terminal; unhandled events (copy, shortcuts) pass on.
        {
            let term = ui.interact(term_rect, focus_id, egui::Sense::click());
            // Focus on press: egui clears press_origin by the release frame.
            if term.hovered() && ui.input(|input| input.pointer.any_pressed()) {
                term.request_focus();
            }
            eprintln!(
                "DBG term clicked={} has_focus={}",
                term.clicked(),
                term.has_focus()
            );
            if term.has_focus() {
                let mut outgoing: Vec<String> = Vec::new();
                let mut copy_selection = false;
                ui.input_mut(|input| {
                    let mut consumed = vec![false; input.events.len()];
                    for (index, event) in input.events.iter().enumerate() {
                        match event {
                            egui::Event::Text(text) => {
                                outgoing.push(text.clone());
                                consumed[index] = true;
                            }
                            egui::Event::Key {
                                key,
                                pressed: true,
                                modifiers,
                                ..
                            } => {
                                if modifiers.ctrl && !modifiers.command {
                                    if *key == egui::Key::C && self.terminal.has_selection() {
                                        copy_selection = true;
                                        consumed[index] = true;
                                    } else if let Some(ch) = terminal_ctrl_char(*key) {
                                        outgoing.push(ch.to_string());
                                        consumed[index] = true;
                                    }
                                } else if !modifiers.command && !modifiers.alt && !modifiers.ctrl {
                                    if *key == egui::Key::Escape && self.terminal.has_selection() {
                                        self.terminal.clear_selection();
                                        consumed[index] = true;
                                    } else if let Some(seq) = self.terminal.key_seq(*key) {
                                        outgoing.push(seq);
                                        consumed[index] = true;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    let mut index = 0;
                    input.events.retain(|_| {
                        let keep = !consumed[index];
                        index += 1;
                        keep
                    });
                });
                for chunk in outgoing {
                    self.terminal.send_input(&chunk);
                }
                // Clipboard writes need the ctx lock; never call them inside
                // input_mut (it already holds the write lock).
                if copy_selection {
                    let text = self.terminal.selection_text();
                    self.ctx.copy_text(text);
                    self.toasts.success(&self.ctx, t!("已复制选中"));
                }
            }
        }
    }

    fn trajectory_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        TextInput::new(&mut self.traj_filter)
            .placeholder(t!("过滤轨迹"))
            .search(true)
            .accessible_name(t!("过滤轨迹"))
            .show(ui);
        let mut groups = if self.compose_open {
            Vec::new()
        } else {
            trajectory::groups(&self.events, self.traj_fold_tools)
        };
        let filter = self.traj_filter.trim().to_lowercase();
        if !filter.is_empty() {
            for group in &mut groups {
                group.rows.retain(|row| {
                    row.text.to_lowercase().contains(&filter)
                        || row.detail.to_lowercase().contains(&filter)
                });
            }
            groups.retain(|group| !group.rows.is_empty());
        }
        let row_count: usize = groups.iter().map(|group| group.rows.len()).sum();
        let span_start = groups
            .iter()
            .map(|group| group.start_ms)
            .filter(|ms| *ms != i64::MAX)
            .min();
        let span_end = groups
            .iter()
            .map(|group| group.end_ms)
            .filter(|ms| *ms != i64::MIN)
            .max();
        if let (Some(start), Some(end)) = (span_start, span_end) {
            let total = (end - start).max(1);
            let zoom = self.traj_zoom.clamp(1.0, 12.0);
            let width = ui.available_width() * zoom;
            egui::ScrollArea::horizontal()
                .id_salt("native-traj-gantt")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    // A thin rail with one segment per turn: neighbouring turns
                    // keep a hairline of track between them, and the segment
                    // under the pointer lifts out of the rail.
                    let (track, _) =
                        ui.allocate_exact_size(egui::Vec2::new(width, 18.0), egui::Sense::hover());
                    let rail = egui::Rect::from_center_size(
                        track.center(),
                        egui::Vec2::new(track.width(), 6.0),
                    );
                    ui.painter().rect_filled(
                        rail,
                        egui::CornerRadius::same(2),
                        theme.palette.surface_inset,
                    );
                    for (index, group) in groups.iter().enumerate() {
                        if group.start_ms == i64::MAX {
                            continue;
                        }
                        let x0 = rail.left()
                            + ((group.start_ms - start) as f32 / total as f32) * rail.width();
                        let x1 = rail.left()
                            + ((group.end_ms - start) as f32 / total as f32) * rail.width();
                        let bar = egui::Rect::from_min_max(
                            egui::Pos2::new(x0 + 1.0, rail.top()),
                            egui::Pos2::new((x1 - 1.0).max(x0 + 3.0), rail.bottom()),
                        );
                        let color = match group.status.as_str() {
                            "failed" | "error" => theme.palette.danger,
                            "running" => theme.palette.accent,
                            "cancelled" | "canceled" => theme.palette.warning,
                            _ => theme.palette.success,
                        };
                        let response = ui.interact(
                            bar,
                            ui.scope_id().with(("native-traj-bar", index)),
                            egui::Sense::click(),
                        );
                        let hovered = response.hovered();
                        ui.painter().rect_filled(
                            bar,
                            egui::CornerRadius::same(2),
                            if hovered {
                                color
                            } else {
                                color.gamma_multiply(190.0 / 255.0)
                            },
                        );
                        if hovered {
                            ui.painter().rect_stroke(
                                bar.expand(2.0),
                                egui::CornerRadius::same(4),
                                Stroke::new(1.0, color.gamma_multiply(90.0 / 255.0)),
                                egui::StrokeKind::Outside,
                            );
                        }
                        let seconds = (group.end_ms - group.start_ms).max(0) / 1000;
                        let tip = crate::i18n::fill(
                            t!("回合 {} · {} · {} 行"),
                            &[
                                ("", (index + 1).to_string()),
                                ("", duration(seconds)),
                                ("", group.rows.len().to_string()),
                            ],
                        );
                        let response = Tooltip::new(tip.as_str())
                            .show(&response)
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if response.clicked() {
                            self.drill_stack.push(group.turn_id.clone());
                        }
                    }
                });
            ui.add_space(6.0);
        }

        ui.horizontal(|ui| {
            Badge::new(crate::i18n::fill(
                t!("{row_count} 行"),
                &[("row_count", row_count.to_string())],
            ))
            .show(ui);
            let turns = groups
                .iter()
                .filter(|group| group.start_ms != i64::MAX)
                .count();
            if let (Some(start), Some(end)) = (span_start, span_end) {
                ui.label(
                    RichText::new(
                        t!("{turns} 回合 · {}")
                            .replacen("{turns}", &turns.to_string(), 1)
                            .replacen("{}", &duration((end - start).max(0) / 1000), 1),
                    )
                    .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                    .color(theme.palette.label_tertiary),
                );
            }
            if self.traj_fold_tools {
                Badge::new(t!("工具已折叠")).bordered(false).show(ui);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if self.traj_fold_tools {
                    t!("显示工具")
                } else {
                    t!("折叠工具")
                };
                if Button::new(label)
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    self.traj_fold_tools = !self.traj_fold_tools;
                }
                if crate::widgets::row_action(Icon::Plus, t!("放大甘特"))
                    .show(ui)
                    .clicked()
                {
                    self.traj_zoom = (self.traj_zoom * 1.5).min(12.0);
                }
                if crate::widgets::row_action(Icon::Minus, t!("缩小甘特"))
                    .show(ui)
                    .clicked()
                {
                    self.traj_zoom = (self.traj_zoom / 1.5).max(1.0);
                }
            });
        });
        ui.add_space(6.0);
        if self.compose_open {
            Notice::info(t!("新会话还没有轨迹"))
                .body(t!("发送第一条消息后，这里会按回合列出事件。"))
                .show(ui);
            return;
        }
        if groups.is_empty() {
            EmptyState::new(Icon::List, t!("还没有轨迹"))
                .description(t!("事件到达后会按回合分组显示。"))
                .show(ui);
            return;
        }

        let mut turn_info: HashMap<String, (String, String)> = HashMap::new();
        for turn in &self.turns {
            turn_info.insert(turn.id.clone(), (turn.goal.clone(), turn.status.clone()));
        }

        ScrollArea::vertical()
            .id_salt("native-trajectory")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (index, group) in groups.iter().enumerate() {
                    let (goal, status) = turn_info
                        .get(&group.turn_id)
                        .cloned()
                        .unwrap_or_else(|| (String::new(), String::new()));
                    ui.horizontal(|ui| {
                        Badge::new(t!("回合 {}").replace("{}", &(index + 1).to_string()))
                            .tone(Tone::Accent)
                            .bordered(false)
                            .show(ui);
                        if !status.is_empty() {
                            Badge::new(status.as_str())
                                .tone(status_tone(&status))
                                .show(ui);
                        }
                        if group.tools > 0 {
                            Badge::new(t!("{} 工具").replace("{}", &group.tools.to_string()))
                                .bordered(false)
                                .show(ui);
                        }
                        if !goal.is_empty() {
                            ui.label(
                                RichText::new(crate::modules::truncate(goal.as_str(), 48))
                                    .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                    .color(theme.palette.label_secondary),
                            );
                        }
                    });
                    ui.add_space(4.0);
                    for row in &group.rows {
                        render_traj_row(ui, theme, row, &mut self.traj_expanded);
                    }
                    ui.add_space(8.0);
                }
            });
    }

    fn changes_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) -> Option<ChangesUiAction> {
        if let Some((path, staged)) = &self.diff_target {
            let mut back = false;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(path.as_str())
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .color(theme.palette.label_secondary),
                );
                if *staged {
                    Badge::new(t!("已暂存")).show(ui);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if crate::widgets::row_action(Icon::ChevronLeft, t!("返回变更列表"))
                        .show(ui)
                        .clicked()
                    {
                        back = true;
                    }
                });
            });
            if back {
                return Some(ChangesUiAction::Back);
            }
            ui.add_space(6.0);
            if let Some(error) = &self.changes_error {
                Notice::danger(t!("读取 diff 失败"))
                    .body(error.as_str())
                    .show(ui);
                return None;
            }
            if let Some(diff) = &self.diff {
                if diff.binary {
                    Notice::warning(t!("二进制文件"))
                        .body(t!("该文件没有可显示的文本 diff。"))
                        .show(ui);
                } else {
                    if diff.untracked {
                        Notice::info(t!("未跟踪文件"))
                            .body(t!("该文件尚未加入 git，diff 显示的是完整内容。"))
                            .show(ui);
                        ui.add_space(6.0);
                    }
                    if diff.truncated {
                        Notice::warning(t!("Diff 已截断")).show(ui);
                        ui.add_space(6.0);
                    }
                    if !diff.error.is_empty() {
                        Notice::danger(t!("Diff 不可用"))
                            .body(diff.error.as_str())
                            .show(ui);
                    } else if let Some(view) = &mut self.diff_view {
                        view.show(ui);
                    } else {
                        Skeleton::new(ui.available_width(), 14.0).show(ui);
                    }
                }
            } else {
                Skeleton::new(ui.available_width(), 14.0).show(ui);
            }
            return None;
        }

        let mut refresh = false;
        let mut checkout: Option<String> = None;
        let mut open_commit = false;
        if let Some(project) = self.current_project() {
            let api = self.api.clone();
            let ctx = self.ctx.clone();
            self.git_branches
                .ensure(&ctx, move || api.git_branches(&project));
        }
        ui.horizontal(|ui| {
            if let Some(changes) = &self.changes {
                let branches = self.git_branches.value().cloned().unwrap_or_default();
                if !branches.branches.is_empty() {
                    let mut current = if branches.current.is_empty() {
                        changes.branch.clone()
                    } else {
                        branches.current.clone()
                    };
                    let options: Vec<(String, &str)> = branches
                        .branches
                        .iter()
                        .map(|branch| (branch.clone(), branch.as_str()))
                        .collect();
                    if Select::new("native-git-branch", &mut current, &options)
                        .width(160.0)
                        .show(ui)
                        .changed()
                    {
                        checkout = Some(current);
                    }
                } else if !changes.branch.is_empty() {
                    Badge::new(changes.branch.as_str())
                        .tone(Tone::Accent)
                        .show(ui);
                }
                if changes.ahead > 0 {
                    Badge::new(format!("↑{}", changes.ahead)).show(ui);
                }
                if changes.behind > 0 {
                    Badge::new(format!("↓{}", changes.behind)).show(ui);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if crate::widgets::row_action(Icon::Refresh, t!("刷新变更"))
                    .show(ui)
                    .clicked()
                {
                    refresh = true;
                }
                if Button::new(t!("提交"))
                    .icon(Icon::Check)
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    open_commit = true;
                }
            });
        });
        if open_commit {
            self.commit_open = true;
        }
        if let Some(branch) = checkout {
            return Some(ChangesUiAction::Checkout { branch });
        }
        if refresh {
            return Some(ChangesUiAction::Refresh);
        }
        ui.add_space(6.0);

        if let Some(error) = &self.changes_error {
            Notice::danger(t!("读取 git 状态失败"))
                .body(error.as_str())
                .show(ui);
            return None;
        }
        if self.changes_loading {
            for _ in 0..6 {
                Skeleton::text().show(ui);
                ui.add_space(6.0);
            }
            return None;
        }
        let Some(changes) = &self.changes else {
            EmptyState::new(Icon::GitBranch, t!("还没有变更"))
                .description(t!("打开会话后刷新，或确认项目是一个 git 仓库。"))
                .show(ui);
            return None;
        };
        if !changes.error.is_empty() {
            Notice::warning(t!("Git 不可用"))
                .body(changes.error.as_str())
                .show(ui);
            return None;
        }
        if changes.changes.is_empty() {
            EmptyState::new(Icon::Check, t!("工作区干净")).show(ui);
            return None;
        }

        let mut clicked = None;
        TextInput::new(&mut self.changes_filter)
            .search(true)
            .placeholder(t!("筛选变更"))
            .accessible_name(t!("筛选变更"))
            .show(ui);
        ui.add_space(8.0);
        let query = self.changes_filter.trim().to_lowercase();
        let matches = |change: &GitFileChangeDto| {
            query.is_empty()
                || change.file.to_lowercase().contains(&query)
                || change
                    .orig_file
                    .as_deref()
                    .is_some_and(|orig| orig.to_lowercase().contains(&query))
        };
        let staged: Vec<&GitFileChangeDto> = changes
            .changes
            .iter()
            .filter(|change| change.staged && matches(change))
            .collect();
        let unstaged: Vec<&GitFileChangeDto> = changes
            .changes
            .iter()
            .filter(|change| !change.staged && matches(change))
            .collect();
        let mut stage_all = None;
        let mut copy_path = None;
        ScrollArea::vertical()
            .id_salt("native-git-changes")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (title, items, stage_target) in [
                    (t!("已暂存"), &staged, false),
                    (t!("未暂存"), &unstaged, true),
                ] {
                    if items.is_empty() {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(title)
                                .font(theme.font_id(TextRole::Caption))
                                .strong()
                                .color(theme.palette.label_secondary),
                        );
                        Badge::new(items.len().to_string()).bordered(false).show(ui);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if Button::new(if stage_target {
                                t!("全部暂存")
                            } else {
                                t!("全部取消")
                            })
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                            {
                                stage_all = Some(stage_target);
                            }
                        });
                    });
                    ui.add_space(4.0);
                    for change in items {
                        let tone = git_status_tone(&change.status);
                        let mut staged_state = change.staged;
                        let mut stage_request = None;
                        let label = if let Some(orig) = &change.orig_file {
                            format!("{} ← {}", change.file, orig)
                        } else {
                            change.file.clone()
                        };
                        ui.horizontal(|ui| {
                            if Checkbox::new(&mut staged_state, "").show(ui).changed() {
                                stage_request = Some((change.file.clone(), staged_state));
                            }
                            let response = ListRow::new(label.as_str())
                                .icon(DocumentKind::from_path(&change.file).icon())
                                .badge(change.status.as_str(), tone)
                                .show(ui);
                            if response.clicked() {
                                clicked = Some(ChangesUiAction::Open {
                                    path: change.file.clone(),
                                    staged: change.staged,
                                });
                            }
                            let path = change.file.clone();
                            response.context_menu(|ui| {
                                if menu_item(ui, t!("复制路径"), Some(Icon::Copy), None, true)
                                    .clicked()
                                {
                                    copy_path = Some(path.clone());
                                }
                            });
                        });
                        if let Some((path, staged_state)) = stage_request {
                            clicked = Some(ChangesUiAction::Stage {
                                path,
                                staged: staged_state,
                            });
                        }
                    }
                    ui.add_space(8.0);
                }
            });
        if let Some(stage) = stage_all {
            clicked = Some(ChangesUiAction::StageAll { stage });
        }
        if let Some(path) = copy_path {
            clicked = Some(ChangesUiAction::CopyPath { path });
        }
        if let Some(project) = self.current_project() {
            let api = self.api.clone();
            let ctx = self.ctx.clone();
            self.git_remotes
                .ensure(&ctx, move || api.git_remotes(&project));
            let api = self.api.clone();
            let ctx = self.ctx.clone();
            self.git_creds.ensure(&ctx, move || api.git_credentials());
        }
        Collapse::new("native-git-remote-creds", t!("远程与凭据"))
            .open(false)
            .show(ui, |ui| {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t!("远程"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if Button::new(t!("添加远程"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            self.remote_open = true;
                        }
                    });
                });
                ui.add_space(4.0);
                let remotes = self.git_remotes.value().cloned().unwrap_or_default();
                for remote in &remotes.remotes {
                    ui.horizontal(|ui| {
                        Badge::new(remote.name.as_str()).tone(Tone::Accent).show(ui);
                        ui.label(
                            RichText::new(crate::modules::truncate(remote.fetch_url.as_str(), 40))
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                        );
                    });
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t!("凭据"))
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if Button::new(t!("添加凭据"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            self.cred_open = true;
                        }
                    });
                });
                ui.add_space(4.0);
                let creds = self.git_creds.value().cloned().unwrap_or_default();
                for cred in &creds.credentials {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(cred.host.as_str())
                                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                .color(theme.palette.label_secondary),
                        );
                        Badge::new(if cred.has_token {
                            t!("已存 token")
                        } else {
                            t!("无 token")
                        })
                        .bordered(false)
                        .show(ui);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if crate::widgets::row_danger(Icon::Trash, t!("删除凭据"))
                                .show(ui)
                                .clicked()
                            {
                                self.cred_delete = Some(cred.host.clone());
                            }
                        });
                    });
                    if self.cred_delete.as_deref() == Some(cred.host.as_str()) {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(t!("删除该凭据？"))
                                    .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                    .color(theme.palette.label_secondary),
                            );
                            if Button::new(t!("取消"))
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                self.cred_delete = None;
                            }
                            if Button::danger(t!("删除"))
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                self.cred_delete = None;
                                if self.network {
                                    let api = self.api.clone();
                                    let tx = self.tx.clone();
                                    let ctx = self.ctx.clone();
                                    let host = cred.host.clone();
                                    std::thread::spawn(move || {
                                        let result = api.git_delete_credential(&host);
                                        let message = match result {
                                            Ok(()) => Loaded::Toast {
                                                success: true,
                                                message: t!("已删除凭据").to_owned(),
                                            },
                                            Err(error) => Loaded::Toast {
                                                success: false,
                                                message: error,
                                            },
                                        };
                                        let _ = tx.send(message);
                                        if let Ok(creds) = api.git_credentials() {
                                            let _ = tx.send(Loaded::GitCreds { creds });
                                        }
                                        ctx.request_repaint();
                                    });
                                } else {
                                    self.toasts.success(&self.ctx, t!("已删除凭据（演示数据）"));
                                }
                            }
                        });
                    }
                }
            });
        self.remote_dialog(ui);
        self.cred_dialog(ui);
        if self.commit_open {
            let mut open = self.commit_open;
            let mut commit = false;
            let mut cancel = false;
            danmo_ui::widgets::Dialog::new("native-git-commit", t!("提交变更"))
                .width(440.0)
                .show(&ui.ctx().clone(), &mut open, |ui| {
                    let staged_count = self
                        .changes
                        .as_ref()
                        .map(|changes| {
                            changes
                                .changes
                                .iter()
                                .filter(|change| change.staged)
                                .count()
                        })
                        .unwrap_or(0);
                    ui.horizontal(|ui| {
                        Badge::new(crate::i18n::fill(
                            t!("{staged_count} 已暂存"),
                            &[("staged_count", staged_count.to_string())],
                        ))
                        .tone(if staged_count > 0 {
                            Tone::Success
                        } else {
                            Tone::Warning
                        })
                        .bordered(false)
                        .show(ui);
                        if staged_count == 0 {
                            ui.label(
                                RichText::new(t!("先暂存要提交的文件"))
                                    .font(theme.font_id(TextRole::Caption))
                                    .color(theme.palette.label_tertiary),
                            );
                        }
                    });
                    ui.add_space(8.0);
                    TextInput::new(&mut self.commit_message)
                        .label(t!("提交信息"))
                        .multiline(3)
                        .show(ui);
                    ui.add_space(12.0);
                    match crate::widgets::dialog_footer(
                        ui,
                        t!("取消"),
                        t!("提交"),
                        !self.commit_message.trim().is_empty(),
                        false,
                        false,
                    ) {
                        crate::widgets::DialogAction::Cancel => cancel = true,
                        crate::widgets::DialogAction::Confirm => commit = true,
                        crate::widgets::DialogAction::None => {}
                    }
                });
            if cancel || !open {
                self.commit_open = false;
            } else if commit {
                let message = self.commit_message.trim().to_owned();
                self.commit_message.clear();
                self.commit_open = false;
                return Some(ChangesUiAction::Commit { message });
            }
        }
        clicked
    }

    fn remote_dialog(&mut self, ui: &mut egui::Ui) {
        if !self.remote_open {
            return;
        }
        let ctx = ui.ctx().clone();
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        let (name, url) = &mut self.remote_form;
        danmo_ui::widgets::Dialog::new("native-git-remote", t!("添加远程"))
            .width(440.0)
            .show(&ctx, &mut open, |ui| {
                TextInput::new(name)
                    .label(t!("名称"))
                    .hint("origin")
                    .show(ui);
                ui.add_space(6.0);
                TextInput::new(url)
                    .label("URL")
                    .hint("https://github.com/org/repo.git")
                    .show(ui);
                ui.add_space(12.0);
                match crate::widgets::dialog_footer(
                    ui,
                    t!("取消"),
                    t!("保存"),
                    !name.trim().is_empty() && !url.trim().is_empty(),
                    false,
                    false,
                ) {
                    crate::widgets::DialogAction::Cancel => cancel = true,
                    crate::widgets::DialogAction::Confirm => save = true,
                    crate::widgets::DialogAction::None => {}
                }
            });
        if cancel || !open {
            self.remote_open = false;
        } else if save {
            let (name, url) = self.remote_form.clone();
            self.remote_open = false;
            if let Some(project) = self.current_project() {
                if self.network {
                    let api = self.api.clone();
                    let tx = self.tx.clone();
                    let ctx = self.ctx.clone();
                    std::thread::spawn(move || {
                        match api.git_add_remote(&project, &name, &url) {
                            Ok(remotes) => {
                                let _ = tx.send(Loaded::GitRemotes { remotes });
                            }
                            Err(error) => {
                                let _ = tx.send(Loaded::Toast {
                                    success: false,
                                    message: error,
                                });
                            }
                        }
                        ctx.request_repaint();
                    });
                } else {
                    self.toasts.success(&self.ctx, t!("已添加远程（演示数据）"));
                }
            }
        }
    }

    fn cred_dialog(&mut self, ui: &mut egui::Ui) {
        if !self.cred_open {
            return;
        }
        let ctx = ui.ctx().clone();
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        let (host, username, token) = &mut self.cred_form;
        danmo_ui::widgets::Dialog::new("native-git-cred", t!("添加凭据"))
            .width(440.0)
            .show(&ctx, &mut open, |ui| {
                TextInput::new(host)
                    .label("Host")
                    .hint("github.com")
                    .show(ui);
                ui.add_space(6.0);
                TextInput::new(username).label(t!("用户名")).show(ui);
                ui.add_space(6.0);
                TextInput::new(token).label("Token").show(ui);
                ui.add_space(12.0);
                match crate::widgets::dialog_footer(
                    ui,
                    t!("取消"),
                    t!("保存"),
                    !host.trim().is_empty() && !token.trim().is_empty(),
                    false,
                    false,
                ) {
                    crate::widgets::DialogAction::Cancel => cancel = true,
                    crate::widgets::DialogAction::Confirm => save = true,
                    crate::widgets::DialogAction::None => {}
                }
            });
        if cancel || !open {
            self.cred_open = false;
        } else if save {
            let (host, username, token) = self.cred_form.clone();
            self.cred_open = false;
            self.cred_form = (String::new(), String::new(), String::new());
            if let Some(project) = self.current_project() {
                if self.network {
                    let api = self.api.clone();
                    let tx = self.tx.clone();
                    let ctx = self.ctx.clone();
                    std::thread::spawn(move || {
                        let result = api.git_put_credential(&project, &host, &username, &token);
                        let message = match result {
                            Ok(()) => Loaded::Toast {
                                success: true,
                                message: t!("已保存凭据").to_owned(),
                            },
                            Err(error) => Loaded::Toast {
                                success: false,
                                message: error,
                            },
                        };
                        let _ = tx.send(message);
                        if let Ok(creds) = api.git_credentials() {
                            let _ = tx.send(Loaded::GitCreds { creds });
                        }
                        ctx.request_repaint();
                    });
                } else {
                    self.toasts.success(&self.ctx, t!("已保存凭据（演示数据）"));
                }
            }
        }
    }

    fn web_panel(&mut self, ui: &mut egui::Ui) {
        let send = {
            let cover = self
                .rail_material_active()
                .then(|| self.effective_theme().palette.bg_elevated);
            let panel = self
                .web
                .get_or_insert_with(|| danmo_webview::WebViewPanel::new("about:blank"));
            panel.show(ui);
            // The child view sits above egui. When a menu hides it, the rect
            // egui cleared would otherwise show the desktop through a
            // transparent material window.
            if let (Some(fill), Some(rect)) = (cover, panel.placeholder_rect()) {
                ui.painter()
                    .rect_filled(rect, egui::CornerRadius::ZERO, fill);
            }
            panel.take_send_request()
        };
        if let Some(prompt) = send {
            let draft = self.draft.trim_end().to_owned();
            self.draft = if draft.is_empty() {
                prompt
            } else {
                format!("{draft}\n\n{prompt}")
            };
            self.refocus_composer = true;
            self.toasts.success(&self.ctx, t!("元素批注已填入输入框"));
        }
    }

    fn open_file_in_browser(&mut self, path: &str) {
        let url = if self.network {
            let Some(project) = self.current_project() else {
                self.toasts.danger(&self.ctx, t!("当前会话没有关联项目"));
                return;
            };
            self.api.raw_file_url(&project, path)
        } else {
            format!(
                "data:text/html;base64,{}",
                crate::attach::encode_base64(self.file_raw.as_bytes())
            )
        };
        let panel = self
            .web
            .get_or_insert_with(|| danmo_webview::WebViewPanel::new(url.clone()));
        panel.navigate(url);
        self.open_right_tab(TAB_BROWSER);
    }

    fn file_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) -> Option<FileUiAction> {
        // Files tab: lazy-loaded directory tree on the left, stable document
        // preview on the right. Expanding branches never replaces the preview.
        let rect = ui.available_rect_before_wrap();
        if rect.width() < 120.0 || rect.height() < 40.0 {
            return None;
        }
        ui.allocate_exact_size(rect.size(), egui::Sense::hover());

        let min_tree = 180.0;
        let min_view = 220.0;
        let divider_w = 7.0;
        let max_tree = (rect.width() - min_view - divider_w).max(min_tree);
        let mut tree_w = self.files_tree_width.clamp(min_tree, max_tree);

        let divider_rect = egui::Rect::from_min_size(
            egui::Pos2::new(rect.left() + tree_w, rect.top()),
            egui::Vec2::new(divider_w, rect.height()),
        );
        let divider = ui.interact(
            divider_rect,
            ui.scope_id().with("native-files-divider"),
            egui::Sense::drag(),
        );
        if divider.hovered() || divider.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if divider.dragged() {
            tree_w = (tree_w + divider.drag_delta().x).clamp(min_tree, max_tree);
        }
        self.files_tree_width = tree_w;

        ui.painter().rect_filled(
            egui::Rect::from_min_size(
                egui::Pos2::new(divider_rect.center().x - 0.5, divider_rect.top() + 6.0),
                egui::Vec2::new(1.0, (divider_rect.height() - 12.0).max(0.0)),
            ),
            egui::CornerRadius::ZERO,
            theme.palette.border_hairline,
        );

        let tree_rect = egui::Rect::from_min_max(
            rect.min,
            egui::Pos2::new(rect.left() + tree_w, rect.bottom()),
        );
        let view_rect = egui::Rect::from_min_max(
            egui::Pos2::new(rect.left() + tree_w + divider_w, rect.top()),
            rect.max,
        );

        let action = ui
            .scope_builder(
                egui::UiBuilder::new()
                    .max_rect(tree_rect)
                    .layout(Layout::top_down(Align::Min)),
                |ui| self.file_list_pane(ui, theme),
            )
            .inner;
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(view_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| self.file_view_pane(ui, theme),
        );
        action
    }

    fn file_list_pane(&mut self, ui: &mut egui::Ui, theme: &Theme) -> Option<FileUiAction> {
        let mut action = None;
        egui::Frame::new()
            .inner_margin(Margin::symmetric(8, 8))
            .show(ui, |ui| {
                let mut selected_root = file_path_root(&self.files_path).to_owned();
                let mut roots = vec![(String::new(), t!("主目录"))];
                if let Some(project) = self
                    .current_project()
                    .and_then(|id| self.projects.iter().find(|project| project.id == id))
                {
                    roots.extend(
                        project
                            .accessible_directories
                            .iter()
                            .filter(|directory| !directory.alias.trim().is_empty())
                            .map(|directory| {
                                (
                                    format!("@{}", directory.alias.trim()),
                                    directory.alias.as_str(),
                                )
                            }),
                    );
                }
                ui.horizontal(|ui| {
                    let select_width = (ui.available_width() - 60.0).max(72.0);
                    if Select::new("native-file-root", &mut selected_root, &roots)
                        .width(select_width)
                        .ghost(true)
                        .show(ui)
                        .changed()
                    {
                        action = Some(FileUiAction::SwitchRoot(selected_root));
                    }
                    if crate::widgets::row_action(Icon::ChevronUp, t!("收起全部目录"))
                        .show(ui)
                        .clicked()
                    {
                        action = Some(FileUiAction::CollapseAll);
                    }
                    if crate::widgets::row_action(Icon::Refresh, t!("刷新文件"))
                        .show(ui)
                        .clicked()
                    {
                        action = Some(FileUiAction::Refresh);
                    }
                });
                ui.add_space(8.0);
                TextInput::new(&mut self.files_filter)
                    .search(true)
                    .placeholder(t!("筛选文件"))
                    .accessible_name(t!("筛选文件"))
                    .width(ui.available_width())
                    .show(ui);
                ui.add_space(8.0);

                if let Some(error) = &self.files_error {
                    Notice::danger(t!("读取目录失败"))
                        .body(error.as_str())
                        .show(ui);
                } else if self.files_loading {
                    for _ in 0..6 {
                        Skeleton::text().show(ui);
                        ui.add_space(6.0);
                    }
                } else if self.files.is_empty() && self.files_filter.trim().is_empty() {
                    EmptyState::new(Icon::Folder, t!("目录为空")).show(ui);
                } else {
                    let lines = self.file_tree_lines();
                    if lines.is_empty() {
                        EmptyState::new(Icon::Search, t!("没有匹配文件"))
                            .description(t!("尝试缩短文件名或清除筛选。"))
                            .show(ui);
                    } else {
                        let selected = self.file_selected.clone();
                        let filter_active = !self.files_filter.trim().is_empty();
                        let reveal_pending = self.files_reveal_pending;
                        ScrollArea::vertical()
                            .id_salt("native-file-tree")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 1.0;
                                for line in lines {
                                    match line {
                                        FileTreeLine::Node { node, depth } => {
                                            let is_dir = node.is_dir;
                                            let path = node.path.clone();
                                            let is_selected =
                                                selected.as_deref() == Some(path.as_str());
                                            let response = file_tree_row(
                                                ui,
                                                theme,
                                                &node,
                                                depth,
                                                self.files_expanded.contains(&path),
                                                is_selected,
                                                filter_active,
                                            );
                                            if is_selected && reveal_pending {
                                                response.scroll_to_me(Some(Align::Center));
                                                self.files_reveal_pending = false;
                                            }
                                            if response.clicked() {
                                                action = Some(if is_dir {
                                                    FileUiAction::OpenDir(path)
                                                } else {
                                                    FileUiAction::OpenFile(path)
                                                });
                                            }
                                        }
                                        FileTreeLine::Loading { depth } => {
                                            ui.horizontal(|ui| {
                                                ui.add_space(depth as f32 * 14.0 + 24.0);
                                                Spinner::new().size(13.0).show(ui);
                                                ui.label(
                                                    RichText::new(t!("正在加载目录"))
                                                        .font(theme.font_id(TextRole::Caption))
                                                        .color(theme.palette.label_tertiary),
                                                );
                                            });
                                        }
                                        FileTreeLine::Error { path, error, depth } => {
                                            ui.horizontal(|ui| {
                                                ui.add_space(depth as f32 * 14.0 + 24.0);
                                                ui.label(
                                                    RichText::new(t!("读取目录失败"))
                                                        .font(theme.font_id(TextRole::Caption))
                                                        .color(theme.palette.danger),
                                                )
                                                .on_hover_text(error);
                                                if crate::widgets::row_action(
                                                    Icon::Refresh,
                                                    t!("重试"),
                                                )
                                                .show(ui)
                                                .clicked()
                                                {
                                                    action =
                                                        Some(FileUiAction::RetryDir(path.clone()));
                                                }
                                            });
                                        }
                                        FileTreeLine::Empty { depth } => {
                                            ui.horizontal(|ui| {
                                                ui.add_space(depth as f32 * 14.0 + 40.0);
                                                ui.label(
                                                    RichText::new(t!("空目录"))
                                                        .font(theme.font_id(TextRole::Caption))
                                                        .color(theme.palette.label_tertiary),
                                                );
                                            });
                                        }
                                    }
                                }
                            });
                    }
                }
            });
        action
    }

    fn file_tree_lines(&self) -> Vec<FileTreeLine> {
        let query = self.files_filter.trim().to_lowercase();
        if !query.is_empty() {
            let mut nodes = self
                .files
                .iter()
                .chain(self.file_dirs.values().flatten())
                .filter(|node| {
                    node.name.to_lowercase().contains(&query)
                        || node.path.to_lowercase().contains(&query)
                })
                .cloned()
                .collect::<Vec<_>>();
            nodes.sort_by_key(|node| node.path.to_lowercase());
            return nodes
                .into_iter()
                .map(|node| FileTreeLine::Node { node, depth: 0 })
                .collect();
        }

        fn append_children(
            app: &NativeApp,
            nodes: &[FileNodeDto],
            depth: usize,
            lines: &mut Vec<FileTreeLine>,
        ) {
            for node in nodes {
                lines.push(FileTreeLine::Node {
                    node: node.clone(),
                    depth,
                });
                if !node.is_dir || !app.files_expanded.contains(&node.path) {
                    continue;
                }
                if app.files_dir_loading.contains(&node.path) {
                    lines.push(FileTreeLine::Loading { depth: depth + 1 });
                } else if let Some(error) = app.files_dir_errors.get(&node.path) {
                    lines.push(FileTreeLine::Error {
                        path: node.path.clone(),
                        error: error.clone(),
                        depth: depth + 1,
                    });
                } else if let Some(children) = app.file_dirs.get(&node.path) {
                    if children.is_empty() {
                        lines.push(FileTreeLine::Empty { depth: depth + 1 });
                    } else {
                        append_children(app, children, depth + 1, lines);
                    }
                }
            }
        }

        let mut lines = Vec::new();
        append_children(self, &self.files, 0, &mut lines);
        lines
    }

    fn file_view_pane(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        ui.add_space(8.0);
        let Some(selected) = self.file_selected.clone() else {
            EmptyState::new(Icon::FileText, t!("选择一个文件查看内容"))
                .description(t!("左侧选择一个文件，内容会显示在这里。"))
                .show(ui);
            return;
        };

        let editing = self
            .file_preview
            .as_ref()
            .is_some_and(FilePreview::is_editing);
        let is_office = self
            .file_preview
            .as_ref()
            .is_some_and(FilePreview::is_office);
        let office_read_only = self
            .file_preview
            .as_ref()
            .is_some_and(FilePreview::office_read_only);
        let office_dirty = self
            .file_preview
            .as_ref()
            .is_some_and(FilePreview::office_dirty);
        let can_copy = self
            .file_preview
            .as_ref()
            .is_some_and(FilePreview::can_copy_content);
        let office_save_shortcut = is_office
            && !office_read_only
            && office_dirty
            && ui.input(|input| input.modifiers.command && input.key_pressed(egui::Key::S));
        let mut close = false;
        let mut open_browser = false;
        let mut save_office = false;
        let mut copy_content = false;
        let mut copy_path = false;
        let mut toggle_source = false;
        let mut mode_change: Option<bool> = None;
        let html = selected.to_ascii_lowercase().ends_with(".html")
            || selected.to_ascii_lowercase().ends_with(".htm");
        let editable_text = self
            .file_preview
            .as_ref()
            .is_some_and(FilePreview::editable_text);
        let has_mode = is_office || editable_text;
        let mut edit_mode = if is_office {
            !office_read_only
        } else {
            editing
        };
        let scale = self
            .file_preview
            .as_ref()
            .and_then(FilePreview::scale_label);
        let file_name = selected
            .rsplit('/')
            .next()
            .unwrap_or(selected.as_str())
            .to_owned();
        let is_markdown = matches!(self.file_preview, Some(FilePreview::Markdown { .. }));
        let markdown_source = match &self.file_preview {
            Some(FilePreview::Markdown { show_source, .. }) => *show_source,
            _ => false,
        };
        let mut meta_parts = vec![human_size(self.file_meta.size)];
        if let Some(scale) = &scale {
            meta_parts.push(scale.clone());
        }
        if self.file_meta.modified > 0 {
            meta_parts.push(file_modified_label(self.file_meta.modified));
        }
        let meta = meta_parts.join(" · ");
        let show_save = is_office && office_dirty && !office_read_only;
        let mode_inline = has_mode && (!office_dirty || ui.available_width() >= 340.0);
        let mut action_width = 48.0;
        if mode_inline {
            action_width += 96.0;
        }
        if show_save {
            action_width += 44.0;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(preview) = &self.file_preview {
                let (rect, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
                preview.kind().icon().paint(
                    ui.painter(),
                    rect.shrink(1.0),
                    theme.palette.label_secondary,
                );
            }
            let name_max = (ui.available_width() - action_width - 24.0).max(24.0);
            let shown = clamp_text_width(ui, &file_name, &theme.font_id(TextRole::Body), name_max);
            ui.add(
                egui::Label::new(
                    RichText::new(shown)
                        .font(theme.font_id(TextRole::Body))
                        .color(theme.palette.label_primary),
                )
                .truncate(),
            )
            .on_hover_text(selected.as_str());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if crate::widgets::row_action(Icon::Close, t!("关闭文件"))
                    .show(ui)
                    .clicked()
                {
                    close = true;
                }
                MenuButton::new(t!("更多操作"))
                    .icon(Icon::MoreHorizontal)
                    .icon_only(true)
                    .show(ui, |ui| {
                        ui.set_min_width(240.0);
                        ui.set_max_width(280.0);
                        let path = clamp_text_width(
                            ui,
                            &selected,
                            &theme.font_id(TextRole::Caption),
                            240.0,
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(path)
                                    .font(theme.font_id(TextRole::Caption))
                                    .color(theme.palette.label_secondary),
                            )
                            .truncate(),
                        )
                        .on_hover_text(selected.as_str());
                        ui.add_space(4.0);
                        let kind_label = self
                            .file_preview
                            .as_ref()
                            .map(|preview| preview.kind().label().to_owned())
                            .unwrap_or_default();
                        ui.label(
                            RichText::new(format!("{} · {}", kind_label, meta))
                                .font(theme.font_id(TextRole::Caption))
                                .color(theme.palette.label_tertiary),
                        );
                        ui.separator();
                        if has_mode && !mode_inline {
                            let label = if edit_mode {
                                t!("预览")
                            } else {
                                t!("编辑")
                            };
                            if menu_item(ui, label, None, None, true).clicked() {
                                mode_change = Some(!edit_mode);
                            }
                        }
                        if menu_item(ui, t!("复制路径"), None, None, true).clicked() {
                            copy_path = true;
                        }
                        if can_copy && menu_item(ui, t!("复制内容"), None, None, true).clicked()
                        {
                            copy_content = true;
                        }
                        if html && menu_item(ui, t!("在浏览器中打开"), None, None, true).clicked()
                        {
                            open_browser = true;
                        }
                        if is_markdown {
                            let label = if markdown_source {
                                t!("查看预览")
                            } else {
                                t!("查看源码")
                            };
                            if menu_item(ui, label, None, None, true).clicked() {
                                toggle_source = true;
                            }
                        }
                    });
                if show_save
                    && Button::primary(t!("保存"))
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                {
                    save_office = true;
                }
                if mode_inline {
                    let options = [(false, t!("预览")), (true, t!("编辑"))];
                    if Segmented::new("native-file-mode", &mut edit_mode, &options)
                        .show(ui)
                        .changed()
                    {
                        mode_change = Some(edit_mode);
                    }
                }
            });
        });
        ui.add_space(8.0);
        if let Some(to_edit) = mode_change {
            if is_office {
                if to_edit {
                    if let Some(preview) = &mut self.file_preview {
                        preview.set_office_read_only(false);
                    }
                } else if office_dirty {
                    self.file_exit_confirm = Some(FileExitAction::ToPreview);
                } else if let Some(preview) = &mut self.file_preview {
                    preview.set_office_read_only(true);
                }
            } else if editable_text {
                if let Some(preview) = &mut self.file_preview {
                    if to_edit {
                        preview.begin_edit();
                    } else {
                        preview.cancel_edit();
                    }
                }
            }
        }
        if close {
            if office_dirty {
                self.file_exit_confirm = Some(FileExitAction::Close);
            } else {
                self.clear_file_selection();
                return;
            }
        }
        if open_browser {
            self.open_file_in_browser(&selected);
            return;
        }
        if copy_path {
            self.ctx.copy_text(selected.clone());
            self.toasts.success(&self.ctx, t!("已复制路径"));
        }
        if copy_content {
            if let Some(text) = self
                .file_preview
                .as_ref()
                .and_then(FilePreview::copy_content)
            {
                if text.is_empty() {
                    self.toasts.warning(&self.ctx, t!("该文档没有可复制的内容"));
                } else {
                    self.ctx.copy_text(text);
                    self.toasts.success(&self.ctx, t!("已复制内容"));
                }
            }
        }
        if toggle_source {
            if let Some(FilePreview::Markdown { show_source, .. }) = &mut self.file_preview {
                *show_source = !*show_source;
            }
        }
        if save_office || office_save_shortcut {
            self.save_office_preview(&selected);
        }
        self.render_file_exit_confirm(&selected);
        ui.add_space(8.0);
        if self.file_loading {
            Skeleton::new(ui.available_width(), 14.0).show(ui);
            return;
        }
        if let Some(error) = &self.file_error {
            Notice::danger(t!("读取文件失败"))
                .body(error.as_str())
                .show(ui);
            return;
        }
        if editing {
            let mut save =
                ui.input(|input| input.modifiers.command && input.key_pressed(egui::Key::S));
            let mut cancel = ui.input(|input| input.key_pressed(egui::Key::Escape));
            let bar_height = 46.0;
            let editor_height = (ui.available_height() - bar_height).max(120.0);
            ui.allocate_ui_with_layout(
                egui::Vec2::new(ui.available_width(), editor_height),
                Layout::top_down(Align::Min),
                |ui| self.show_file_preview_body(ui),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if Button::primary(t!("保存")).show(ui).clicked() {
                        save = true;
                    }
                    if Button::new(t!("取消")).show(ui).clicked() {
                        cancel = true;
                    }
                });
            });
            if cancel {
                if let Some(preview) = &mut self.file_preview {
                    preview.cancel_edit();
                }
            } else if save {
                self.save_file_edit(&selected);
            }
            return;
        }
        self.show_file_preview_body(ui);
    }

    /// Ask the user what to do with unsaved office edits before leaving.
    fn render_file_exit_confirm(&mut self, selected: &str) {
        let Some(action) = self.file_exit_confirm else {
            return;
        };
        let mut open = true;
        let mut choice: Option<u8> = None;
        danmo_ui::widgets::Dialog::new("native-file-exit", t!("未保存的修改"))
            .width(380.0)
            .close_on_backdrop(false)
            .show(&self.ctx, &mut open, |ui| {
                ui.label(t!("当前文档有未保存的修改，退出前要保存吗？"));
                ui.add_space(20.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if Button::primary(t!("保存并退出")).show(ui).clicked() {
                            choice = Some(1);
                        }
                        ui.add_space(8.0);
                        if Button::danger(t!("放弃修改")).show(ui).clicked() {
                            choice = Some(2);
                        }
                        ui.add_space(8.0);
                        if Button::new(t!("取消")).show(ui).clicked() {
                            choice = Some(0);
                        }
                    });
                });
            });
        if !open {
            self.file_exit_confirm = None;
            return;
        }
        match choice {
            Some(1) => {
                self.save_office_preview(selected);
                self.apply_file_exit(action);
                self.file_exit_confirm = None;
            }
            Some(2) => {
                if let Some(preview) = &mut self.file_preview {
                    preview.mark_office_clean();
                }
                self.apply_file_exit(action);
                self.file_exit_confirm = None;
            }
            Some(0) => {
                self.file_exit_confirm = None;
            }
            _ => {}
        }
    }

    fn apply_file_exit(&mut self, action: FileExitAction) {
        match action {
            FileExitAction::ToPreview => {
                if let Some(preview) = &mut self.file_preview {
                    preview.set_office_read_only(true);
                }
            }
            FileExitAction::Close => {
                self.clear_file_selection();
            }
        }
    }

    fn show_file_preview_body(&mut self, ui: &mut egui::Ui) {
        match &mut self.file_preview {
            Some(FilePreview::Image(view)) => view.show(ui),
            Some(FilePreview::Pdf(view)) => view.show(ui),
            Some(FilePreview::Word(view)) => view.show(ui),
            Some(FilePreview::Sheet(view)) => view.show(ui),
            Some(FilePreview::Slides(view)) => view.show(ui),
            // CodeView owns its own scroll area; wrapping it again scrolled the
            // outer container and left the top of the file blank.
            Some(FilePreview::Code { view, .. }) => view.show(ui),
            Some(FilePreview::Markdown {
                preview,
                source,
                show_source,
            }) => {
                if *show_source {
                    source.show(ui);
                } else {
                    ScrollArea::vertical()
                        .id_salt("native-file-preview")
                        .auto_shrink([false, false])
                        .show(ui, |ui| preview.show(ui));
                }
            }
            Some(FilePreview::Text(view)) => view.show(ui),
            Some(FilePreview::Error(error)) => {
                Notice::warning(t!("无法预览文件"))
                    .body(error.as_str())
                    .show(ui);
            }
            Some(FilePreview::Binary) => {
                Notice::warning(t!("暂不支持该格式"))
                    .body(t!(
                        "支持文本、Markdown、图像、PDF、DOCX、XLSX 和 PPTX 文件。"
                    ))
                    .show(ui);
            }
            None => {
                Skeleton::new(ui.available_width(), 14.0).show(ui);
            }
        }
    }

    fn save_office_preview(&mut self, selected: &str) {
        let Some(result) = self
            .file_preview
            .as_ref()
            .and_then(FilePreview::office_save_data_url)
        else {
            return;
        };
        let data = match result {
            Ok(data) => data,
            Err(error) => {
                self.toasts.danger(&self.ctx, error);
                return;
            }
        };
        let path = selected.to_owned();
        if let Some(project) = self.current_project() {
            if self.network {
                let api = self.api.clone();
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                let ok_message = format!("{} {}", t!("已保存文档"), path);
                let save_path = path.clone();
                std::thread::spawn(move || {
                    let message = match api.write_file_binary(&project, &save_path, &data) {
                        Ok(()) => Loaded::OfficeSaved {
                            path: save_path.clone(),
                            ok: true,
                            message: ok_message,
                        },
                        Err(error) => Loaded::OfficeSaved {
                            path: save_path,
                            ok: false,
                            message: error,
                        },
                    };
                    let _ = tx.send(message);
                    ctx.request_repaint();
                });
            } else {
                if let Some(preview) = &mut self.file_preview {
                    preview.mark_office_clean();
                }
                self.toasts.success(
                    &self.ctx,
                    format!("{} {}（演示数据）", t!("已保存文档"), path),
                );
            }
        }
    }

    fn save_file_edit(&mut self, selected: &str) {
        let Some(content) = self
            .file_preview
            .as_mut()
            .and_then(FilePreview::commit_edit)
        else {
            return;
        };
        let path = selected.to_owned();
        if let Some(project) = self.current_project() {
            if self.network {
                let api = self.api.clone();
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                let reload_path = path.clone();
                std::thread::spawn(move || {
                    let message = match api.write_file(&project, &path, &content) {
                        Ok(()) => Loaded::Toast {
                            success: true,
                            message: crate::i18n::fill(
                                t!("已保存 {path}"),
                                &[("path", path.clone())],
                            ),
                        },
                        Err(error) => Loaded::Toast {
                            success: false,
                            message: error,
                        },
                    };
                    let _ = tx.send(message);
                    let _ = tx.send(Loaded::FileReload { path: reload_path });
                    ctx.request_repaint();
                });
            } else {
                self.file_raw = content.clone();
                self.file_preview = Some(file_preview(
                    &self.ctx,
                    &FileContentDto {
                        content,
                        path: path.clone(),
                        ..Default::default()
                    },
                ));
                self.toasts.success(&self.ctx, t!("已保存（演示数据）"));
            }
        }
    }

    fn plan_panel(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        plan: Option<&PlanDoc>,
    ) -> Option<String> {
        let Some(plan) = plan else {
            EmptyState::new(Icon::List, t!("还没有计划"))
                .description(t!(
                    "Plan Mode 中让 Agent 调用 create_plan 后，计划会显示在这里。"
                ))
                .show(ui);
            return None;
        };
        let total = plan.todos.len();
        let completed = plan
            .todos
            .iter()
            .filter(|todo| todo.status == "completed")
            .count();
        let cancelled = plan
            .todos
            .iter()
            .filter(|todo| todo.status == "cancelled")
            .count();
        let running = plan
            .todos
            .iter()
            .filter(|todo| todo.status == "in_progress")
            .count();
        let pending = total - completed - cancelled - running;
        let finished = completed + cancelled;
        let fraction = if total == 0 {
            0.0
        } else {
            finished as f32 / total as f32
        };
        let percent = (fraction * 100.0).round() as i64;
        let all_done = total > 0 && finished == total;
        let busy = self.selected_session_running();
        let show_footer = !all_done;
        let footer_height = if show_footer { 52.0 } else { 0.0 };

        let full = ui.available_rect_before_wrap();
        ui.allocate_rect(full, Sense::hover());
        let body_rect = egui::Rect::from_min_max(
            full.min,
            egui::pos2(full.max.x, (full.max.y - footer_height).max(full.min.y)),
        );
        let copy_text = plan_copy_text(plan);
        let execute_text = plan_execute_prefill(plan);
        let mut copy = false;
        let mut execute = false;
        let expanded_id = ui.make_persistent_id("native-plan-content-expanded");

        let mut body_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(body_rect)
                .layout(Layout::top_down(Align::Min)),
        );
        ScrollArea::vertical()
            .id_salt("native-plan-panel")
            .auto_shrink([false, false])
            .show(&mut body_ui, |ui| {
                ui.set_width(ui.available_width());
                let expanded = ui
                    .data(|data| data.get_temp::<bool>(expanded_id))
                    .unwrap_or(false);
                plan_section_label(ui, theme, t!("计划详情"));
                ui.add_space(4.0);
                let mut toggle_expanded = false;
                let preview_max = (full.height() * 0.3).clamp(160.0, 260.0);
                egui::Frame::new()
                    .fill(theme.palette.bg_group)
                    .stroke(Stroke::new(1.0, theme.palette.border))
                    .corner_radius(egui::CornerRadius::same(theme.radius.card))
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let (status_label, tone, pulse) = if all_done {
                                (t!("已完成"), Tone::Success, false)
                            } else if running > 0 {
                                (t!("进行中"), Tone::Accent, true)
                            } else {
                                (t!("待开始"), Tone::Neutral, false)
                            };
                            plan_status_label(ui, theme, status_label, tone, pulse);
                            if !plan.updated_at.is_empty() {
                                let updated = relative_time(Some(plan.updated_at.as_str()));
                                if !updated.is_empty() {
                                    ui.label(
                                        RichText::new(format!("{} {}", t!("更新"), updated))
                                            .font(theme.font_id(TextRole::Caption))
                                            .color(theme.palette.label_tertiary),
                                    );
                                }
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if crate::widgets::row_action(Icon::Copy, t!("复制计划"))
                                    .tooltip(t!("复制计划"))
                                    .show(ui)
                                    .clicked()
                                {
                                    copy = true;
                                }
                            });
                        });
                        if !plan.name.is_empty() {
                            ui.add_space(8.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(plan.name.as_str())
                                        .font(theme.font_id(TextRole::Title))
                                        .strong()
                                        .color(theme.palette.label_primary),
                                )
                                .wrap(),
                            );
                        }
                        if !plan.overview.is_empty() {
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(plan.overview.as_str())
                                        .font(theme.font_id(TextRole::Body))
                                        .color(theme.palette.label_secondary),
                                )
                                .wrap(),
                            );
                        }
                        if !plan.plan.is_empty() {
                            ui.add_space(8.0);
                            let (rule, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 1.0),
                                Sense::hover(),
                            );
                            ui.painter().rect_filled(
                                rule,
                                egui::CornerRadius::ZERO,
                                theme.palette.border_hairline,
                            );
                            ui.add_space(8.0);
                            let overflow =
                                plan_content_preview(ui, theme, plan, preview_max, expanded);
                            if overflow {
                                ui.add_space(4.0);
                                if plan_expand_toggle(ui, theme, expanded) {
                                    toggle_expanded = true;
                                }
                            }
                        }
                    });
                if toggle_expanded {
                    ui.data_mut(|data| data.insert_temp(expanded_id, !expanded));
                }

                if total > 0 {
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(format!("{} · {}", t!("计划待办"), total))
                                .font(theme.medium_font(11.0))
                                .color(theme.palette.label_tertiary),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} / {} {} · {}%",
                                    finished,
                                    total,
                                    t!("步已完成"),
                                    percent
                                ))
                                .font(theme.medium_font(11.0))
                                .color(theme.palette.label_tertiary),
                            );
                        });
                    });
                    ui.add_space(6.0);
                    if !all_done {
                        plan_progress_bar(ui, theme, &plan.todos, percent);
                        let categories = [completed > 0, running > 0, pending > 0, cancelled > 0]
                            .iter()
                            .filter(|present| **present)
                            .count();
                        if categories > 1 {
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                ui.spacing_mut().item_spacing.y = 4.0;
                                if completed > 0 {
                                    plan_legend_item(
                                        ui,
                                        theme,
                                        theme.palette.success,
                                        format!("{} {}", t!("完成"), completed),
                                    );
                                }
                                if running > 0 {
                                    plan_legend_item(
                                        ui,
                                        theme,
                                        theme.palette.accent,
                                        format!("{} {}", t!("进行"), running),
                                    );
                                }
                                if pending > 0 {
                                    plan_legend_item(
                                        ui,
                                        theme,
                                        theme.palette.label_tertiary,
                                        format!("{} {}", t!("未开始"), pending),
                                    );
                                }
                                if cancelled > 0 {
                                    plan_legend_item(
                                        ui,
                                        theme,
                                        theme.palette.label_tertiary,
                                        format!("{} {}", t!("取消"), cancelled),
                                    );
                                }
                            });
                        }
                    }
                    ui.add_space(8.0);
                    let active_rows: Vec<&crate::plan::PlanTodo> = plan
                        .todos
                        .iter()
                        .filter(|todo| todo.status == "in_progress")
                        .collect();
                    let pending_rows: Vec<&crate::plan::PlanTodo> = plan
                        .todos
                        .iter()
                        .filter(|todo| todo.status == "pending")
                        .collect();
                    let finished_rows: Vec<&crate::plan::PlanTodo> = plan
                        .todos
                        .iter()
                        .filter(|todo| crate::plan::is_finished(&todo.status))
                        .collect();
                    let mixed_active = running > 0 && pending > 0;
                    if running > 0 {
                        if mixed_active {
                            plan_group_label(ui, theme, t!("进行中"), running);
                        }
                        for todo in &active_rows {
                            self.plan_todo_row(ui, theme, todo);
                        }
                        if pending > 0 {
                            ui.add_space(6.0);
                        }
                    }
                    if pending > 0 {
                        if mixed_active {
                            plan_group_label(ui, theme, t!("未开始"), pending);
                        }
                        for todo in &pending_rows {
                            self.plan_todo_row(ui, theme, todo);
                        }
                    }
                    if !finished_rows.is_empty() {
                        ui.add_space(6.0);
                        let finished_title = if cancelled > 0 {
                            format!("{} · {}", t!("已完成 / 已取消"), finished_rows.len())
                        } else {
                            format!("{} · {}", t!("已完成"), finished_rows.len())
                        };
                        plan_disclosure(
                            ui,
                            theme,
                            "native-plan-finished",
                            finished_title.as_str(),
                            false,
                            |ui| {
                                for todo in &finished_rows {
                                    self.plan_todo_row(ui, theme, todo);
                                }
                            },
                        );
                    }
                }
                ui.add_space(12.0);
            });

        if copy {
            self.ctx.copy_text(copy_text);
            self.toasts.success(&self.ctx, t!("已复制计划"));
        }

        if show_footer {
            let footer_rect = egui::Rect::from_min_max(
                egui::pos2(full.min.x, full.max.y - footer_height),
                full.max,
            );
            let mut footer_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(footer_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            footer_ui.set_width(full.width());
            footer_ui.painter().rect_filled(
                egui::Rect::from_min_size(footer_rect.min, egui::vec2(footer_rect.width(), 1.0)),
                egui::CornerRadius::ZERO,
                theme.palette.border_hairline,
            );
            footer_ui.add_space(8.0);
            if busy {
                egui::Frame::new()
                    .fill(theme.palette.bg_group)
                    .stroke(Stroke::new(1.0, theme.palette.border_subtle))
                    .corner_radius(egui::CornerRadius::same(theme.radius.control))
                    .inner_margin(Margin::symmetric(12, 0))
                    .show(&mut footer_ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.set_height(32.0);
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let (slot, _) =
                                ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                            danmo_ui::widgets::pulse_dot(
                                ui,
                                slot.center(),
                                theme.palette.accent,
                                3.0,
                            );
                            ui.label(
                                RichText::new(t!("Agent 运行中"))
                                    .font(theme.font_id(TextRole::Nav))
                                    .color(theme.palette.label_secondary),
                            );
                        });
                    });
            } else if Button::primary(t!("执行计划"))
                .icon(Icon::Play)
                .size(ControlSize::Large)
                .full_width()
                .enabled(!execute_text.is_empty())
                .tooltip(t!("退出计划模式并将计划填入输入框"))
                .show(&mut footer_ui)
                .clicked()
            {
                execute = true;
            }
        }

        if execute {
            self.set_plan_mode(false);
            self.refocus_composer = true;
            return Some(execute_text);
        }
        None
    }

    /// One plan step: status glyph + body-size content. The running step gets
    /// an accent wash and border so the eye lands on the work in hand; finished
    /// steps strike through and drop a text level.
    fn plan_todo_row(&self, ui: &mut egui::Ui, theme: &Theme, todo: &crate::plan::PlanTodo) {
        let running = todo.status == "in_progress";
        let finished = crate::plan::is_finished(&todo.status);
        let frame = if running {
            egui::Frame::new()
                .fill(theme.palette.accent_tint)
                .stroke(Stroke::new(1.0, theme.palette.accent_border))
                .corner_radius(egui::CornerRadius::same(theme.radius.control))
                .inner_margin(Margin::symmetric(8, 8))
        } else {
            egui::Frame::new()
                .fill(egui::Color32::TRANSPARENT)
                .inner_margin(Margin::symmetric(8, 5))
        };
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (slot, mark) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                let center = slot.center();
                match todo.status.as_str() {
                    "completed" => {
                        ui.painter()
                            .circle_filled(center, 8.0, theme.palette.success);
                        Icon::Check.paint(
                            ui.painter(),
                            egui::Rect::from_center_size(center, Vec2::splat(11.0)),
                            theme.palette.ink_on(theme.palette.success),
                        );
                    }
                    "in_progress" => {
                        ui.painter().circle_stroke(
                            center,
                            6.5,
                            Stroke::new(1.5, theme.palette.accent),
                        );
                        danmo_ui::widgets::pulse_dot(ui, center, theme.palette.accent, 3.0);
                    }
                    "cancelled" => {
                        ui.painter().circle_stroke(
                            center,
                            6.5,
                            Stroke::new(1.5, theme.palette.label_quaternary),
                        );
                        Icon::Close.paint(
                            ui.painter(),
                            egui::Rect::from_center_size(center, Vec2::splat(9.0)),
                            theme.palette.label_quaternary,
                        );
                    }
                    _ => {
                        ui.painter().circle_stroke(
                            center,
                            6.5,
                            Stroke::new(1.5, theme.palette.label_tertiary),
                        );
                    }
                }
                mark.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::Role::Label,
                        true,
                        format!("{} {}", todo_label(&todo.status), todo.content),
                    )
                });
                let color = if todo.status == "cancelled" || finished {
                    theme.palette.label_tertiary
                } else {
                    theme.palette.label_primary
                };
                let mut text = RichText::new(todo.content.as_str())
                    .font(theme.font_id(TextRole::Body))
                    .color(color);
                if finished {
                    text = text.strikethrough();
                }
                if running {
                    text = text.strong();
                }
                ui.add(egui::Label::new(text).wrap());
            });
        });
        ui.add_space(2.0);
    }
}
impl eframe::App for NativeApp {
    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(target_os = "macos")]
        frame.set_traffic_lights_position(root.ctx(), egui::Rangef::new(0.0, 52.0), 16.0);
        self.embedded_views = Some(frame.embedded_views().clone());
        self.show_ui(root);
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        if let (Some(embedded), Some(web)) = (&self.embedded_views, &mut self.web) {
            web.sync(embedded, ctx, &output.platform_output);
        }
        if let Some(embedded) = &self.embedded_views {
            self.modules
                .workbench
                .sync(embedded, ctx, &output.platform_output);
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.rail_material_active() {
            [0.0; 4]
        } else {
            self.effective_theme()
                .palette
                .bg_page
                .to_normalized_gamma_f32()
        }
    }
}

/// A summonable expert: avatar initial, name, and a check once summoned.
fn toggle_skill_token(skills: &mut Vec<String>, id: &str) {
    if let Some(position) = skills.iter().position(|skill| skill == id) {
        skills.remove(position);
    } else {
        skills.push(id.to_owned());
    }
}

/// Scale a desired window size to fit 85% of the screen, never upscaling.
fn fit_window_size(width: f32, height: f32, screen: egui::Rect) -> [f32; 2] {
    let scale = (screen.width() * 0.85 / width)
        .min(screen.height() * 0.85 / height)
        .min(1.0);
    [width * scale, height * scale]
}

/// Split a Composer model id into base id and thinking-level suffix. Model ids
/// themselves carry one slash (provider/name), so only a known effort tail is
/// treated as the effort; anything else stays part of the base id.
/// Ctrl+letter control characters (Ctrl+C interrupts, Ctrl+D EOF, ...).
fn terminal_ctrl_char(key: egui::Key) -> Option<char> {
    let letter = match key {
        egui::Key::A => 'a',
        egui::Key::B => 'b',
        egui::Key::C => 'c',
        egui::Key::D => 'd',
        egui::Key::E => 'e',
        egui::Key::F => 'f',
        egui::Key::G => 'g',
        egui::Key::H => 'h',
        egui::Key::I => 'i',
        egui::Key::J => 'j',
        egui::Key::K => 'k',
        egui::Key::L => 'l',
        egui::Key::M => 'm',
        egui::Key::N => 'n',
        egui::Key::O => 'o',
        egui::Key::P => 'p',
        egui::Key::Q => 'q',
        egui::Key::R => 'r',
        egui::Key::S => 's',
        egui::Key::T => 't',
        egui::Key::U => 'u',
        egui::Key::V => 'v',
        egui::Key::W => 'w',
        egui::Key::X => 'x',
        egui::Key::Y => 'y',
        egui::Key::Z => 'z',
        _ => return None,
    };
    char::from_u32(letter as u32 - 'a' as u32 + 1)
}

fn split_model_effort(model: &str) -> (String, Option<String>) {
    match model.rsplit_once('/') {
        Some((head, tail))
            if matches!(tail, "off" | "low" | "medium" | "high" | "xhigh" | "max") =>
        {
            (head.to_owned(), Some(tail.to_owned()))
        }
        _ => (model.to_owned(), None),
    }
}

/// 1px rule on the bottom edge of a chrome row, matching `AppBar`.
fn chrome_hairline(ui: &egui::Ui, rect: egui::Rect, color: egui::Color32) {
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        egui::Stroke::new(1.0, color),
    );
}

fn panel_meta_label(ui: &mut egui::Ui, theme: &Theme, text: impl Into<String>) -> egui::Response {
    ui.label(
        RichText::new(text.into())
            .font(theme.font_id(TextRole::Caption))
            .color(theme.palette.label_secondary),
    )
}

/// Shared 28pt rhythm for fold, thinking and capability rows. These are
/// timeline content, not independent buttons or cards.
fn timeline_activity_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    icon: Icon,
    label: &str,
    interactive: bool,
    open: bool,
    mono: bool,
) -> (egui::Response, bool) {
    let sense = if interactive {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), sense);
    let hovered = interactive && response.hovered();
    if hovered {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(theme.radius.button),
            theme.palette.surface_inset_hover,
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            egui::CornerRadius::same(theme.radius.button),
            Stroke::new(2.0, theme.palette.focus_ring),
            egui::StrokeKind::Inside,
        );
    }
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 8.0, rect.center().y),
        Vec2::splat(14.0),
    );
    icon.paint(
        ui.painter(),
        icon_rect,
        if open || hovered {
            theme.palette.label_secondary
        } else {
            theme.palette.label_quaternary
        },
    );
    let color = if open || hovered {
        theme.palette.label_secondary
    } else {
        theme.palette.label_tertiary
    };
    let font = if mono {
        theme.font_id(TextRole::MonoSmall)
    } else {
        theme.font_id(TextRole::Caption)
    };
    let galley = crate::modules::ellipsized(ui, label, font, color, (rect.width() - 30.0).max(0.0));
    ui.painter().galley(
        egui::pos2(rect.left() + 22.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    let key_activate = interactive
        && response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    if interactive {
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, open, label.to_owned())
        });
        (
            response.on_hover_cursor(egui::CursorIcon::PointingHand),
            key_activate,
        )
    } else {
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label.to_owned()));
        (response, false)
    }
}

fn plan_section_label(ui: &mut egui::Ui, theme: &Theme, label: &str) {
    ui.horizontal(|ui| {
        ui.add_space(2.0);
        ui.label(
            RichText::new(label)
                .font(theme.medium_font(11.0))
                .color(theme.palette.label_tertiary),
        );
    });
}

/// Render the plan body inside a measured viewport. Collapsed previews stop at
/// `max_height` with a soft bottom fade; the returned bool tells the caller
/// whether a Show all / Collapse control is needed.
fn plan_content_preview(
    ui: &mut egui::Ui,
    theme: &Theme,
    plan: &PlanDoc,
    max_height: f32,
    expanded: bool,
) -> bool {
    let viewport = ScrollArea::vertical()
        .id_salt("native-plan-content-preview")
        .max_height(if expanded { 100_000.0 } else { max_height })
        .auto_shrink([false, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .scroll_source(egui::scroll_area::ScrollSource::NONE)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            MarkdownView::new(plan.plan.clone())
                .selectable(true)
                .compact(true)
                .show(ui);
        });
    let overflow = viewport.content_size.y > max_height + 0.5;
    if overflow && !expanded {
        let rect = viewport.inner_rect;
        let fade_height = 28.0_f32.min(rect.height() * 0.5);
        if fade_height > 1.0 {
            let fade = egui::Rect::from_min_max(
                egui::pos2(rect.left(), rect.bottom() - fade_height),
                rect.max,
            );
            let bg = theme.palette.bg_group;
            let clear = egui::Color32::from_rgba_unmultiplied(bg.r(), bg.g(), bg.b(), 0);
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(fade.left_top(), clear);
            mesh.colored_vertex(fade.right_top(), clear);
            mesh.colored_vertex(fade.right_bottom(), bg);
            mesh.colored_vertex(fade.left_bottom(), bg);
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            ui.painter().add(egui::Shape::mesh(mesh));
        }
    }
    overflow
}

fn plan_expand_toggle(ui: &mut egui::Ui, theme: &Theme, expanded: bool) -> bool {
    let label = if expanded {
        t!("收起")
    } else {
        t!("展开全部")
    };
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click());
    let keyboard = response.has_focus()
        && ui.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                || input.consume_key(egui::Modifiers::NONE, egui::Key::Space)
        });
    let hover_t = danmo_ui::widgets::motion::hover(
        ui.ctx(),
        response.id.with("hover"),
        response.hovered(),
        theme.motion.hover,
    );
    if hover_t > 0.0 {
        let fill = theme.palette.surface_inset_hover.gamma_multiply(hover_t);
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(theme.radius.button), fill);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            egui::CornerRadius::same(theme.radius.button),
            Stroke::new(2.0, theme.palette.focus_ring),
            egui::StrokeKind::Inside,
        );
    }
    let color = if response.hovered() {
        theme.palette.label_secondary
    } else {
        theme.palette.label_tertiary
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme.medium_font(11.0), color);
    let label_width = galley.size().x;
    let chevron = 10.0;
    let gap = 5.0;
    let total_width = label_width + gap + chevron;
    let left = rect.center().x - total_width / 2.0;
    let center_y = rect.center().y;
    ui.painter().galley(
        egui::pos2(left, center_y - galley.size().y / 2.0),
        galley,
        color,
    );
    let turn = danmo_ui::widgets::motion::toggle(
        ui.ctx(),
        response.id.with("chevron"),
        expanded,
        theme.motion.disclosure,
    );
    Icon::ChevronDown.paint_rotated(
        ui.painter(),
        egui::Rect::from_center_size(
            egui::pos2(left + label_width + gap + chevron / 2.0, center_y),
            Vec2::splat(chevron),
        ),
        color,
        turn * std::f32::consts::PI,
    );
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    response.clicked() || keyboard
}

fn model_display_label(model: &ModelDto) -> String {
    if model.name.trim().is_empty() {
        model.id.rsplit('/').next().unwrap_or(&model.id).to_owned()
    } else {
        model.name.clone()
    }
}

fn model_picker_label(model: &ModelDto) -> String {
    let model_name = model_display_label(model);
    let provider_name = model.provider_name.trim();
    let account = model.provider_account.trim();
    match (provider_name.is_empty(), account.is_empty()) {
        (true, true) => model_name,
        (false, true) => format!("{model_name} · {provider_name}"),
        (true, false) => format!("{model_name} · {account}"),
        (false, false) => format!("{model_name} · {provider_name} ({account})"),
    }
}

/// Status line in the plan summary card: a colored dot (pulsing while work is
/// live) plus a 13/530 label, quieter than stacking badges.
fn effort_label(effort: &str) -> &'static str {
    match effort {
        "off" => t!("关闭"),
        "low" => t!("低"),
        "medium" => t!("中"),
        "high" => t!("高"),
        "xhigh" => t!("超高"),
        "max" => t!("最大"),
        _ => t!("默认"),
    }
}

fn plan_status_label(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    tone: Tone,
    pulse: bool,
) -> egui::Response {
    let (dot, text) = match tone {
        Tone::Accent => (theme.palette.accent, theme.palette.accent),
        Tone::Success => (theme.palette.success, theme.palette.label_primary),
        Tone::Warning => (theme.palette.warning, theme.palette.label_primary),
        Tone::Danger => (theme.palette.danger, theme.palette.label_primary),
        Tone::Neutral => (theme.palette.label_tertiary, theme.palette.label_secondary),
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme.font_id(TextRole::Nav), text);
    let width = 12.0 + 6.0 + galley.size().x;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 20.0), Sense::hover());
    let center = egui::pos2(rect.left() + 6.0, rect.center().y);
    if pulse {
        danmo_ui::widgets::pulse_dot(ui, center, dot, 3.0);
    } else {
        ui.painter().circle_filled(center, 3.0, dot);
    }
    ui.painter().galley(
        egui::pos2(rect.left() + 18.0, rect.center().y - galley.size().y / 2.0),
        galley,
        text,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
    response
}

fn plan_group_label(ui: &mut egui::Ui, theme: &Theme, label: &str, count: usize) {
    ui.horizontal(|ui| {
        ui.add_space(2.0);
        ui.label(
            RichText::new(format!("{label} · {count}"))
                .font(theme.medium_font(11.0))
                .color(theme.palette.label_tertiary),
        );
    });
    ui.add_space(4.0);
}

fn plan_legend_item(ui: &mut egui::Ui, theme: &Theme, color: egui::Color32, text: String) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let (slot, _) = ui.allocate_exact_size(Vec2::new(8.0, 16.0), Sense::hover());
        ui.painter().circle_filled(slot.center(), 2.5, color);
        ui.label(
            RichText::new(text)
                .font(theme.font_id(TextRole::Caption))
                .color(theme.palette.label_tertiary),
        );
    });
}

/// A segmented bar: one equal slice per step, coloured by status. Falls back
/// to a continuous bar when the step count makes slices too thin to read.
fn plan_progress_bar(
    ui: &mut egui::Ui,
    theme: &Theme,
    todos: &[crate::plan::PlanTodo],
    percent: i64,
) {
    let width = ui.available_width();
    let height = 6.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let radius = egui::CornerRadius::same(3);
    let count = todos.len();
    let gap = 3.0;
    let segment_width = if count > 0 {
        (rect.width() - gap * (count.saturating_sub(1)) as f32) / count as f32
    } else {
        0.0
    };
    let painter = ui.painter();
    if count > 0 && segment_width >= 2.0 {
        for (index, todo) in todos.iter().enumerate() {
            let left = rect.left() + index as f32 * (segment_width + gap);
            let segment = egui::Rect::from_min_size(
                egui::pos2(left, rect.top()),
                egui::vec2(segment_width, height),
            );
            let color = match todo.status.as_str() {
                "completed" => theme.palette.success,
                "in_progress" => theme.palette.accent,
                "cancelled" => theme.palette.fill_quaternary,
                _ => theme.palette.border,
            };
            painter.rect_filled(segment, radius, color);
        }
    } else {
        painter.rect_filled(rect, radius, theme.palette.fill_secondary);
        let fraction = if count == 0 {
            0.0
        } else {
            todos
                .iter()
                .filter(|todo| crate::plan::is_finished(&todo.status))
                .count() as f32
                / count as f32
        };
        if fraction > 0.0 {
            let filled =
                egui::Rect::from_min_size(rect.min, egui::vec2(rect.width() * fraction, height));
            painter.rect_filled(filled, radius, theme.palette.accent);
        }
    }
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, format!("{percent}%"))
    });
}

/// An in-panel disclosure row shared by completed steps and plan details.
fn plan_disclosure<R>(
    ui: &mut egui::Ui,
    theme: &Theme,
    id_salt: &str,
    title: &str,
    default_open: bool,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    let id = ui.make_persistent_id(("native-plan-disclosure", id_salt));
    let mut open = ui
        .data(|data| data.get_temp::<bool>(id))
        .unwrap_or(default_open);
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 32.0), Sense::click());
    let keyboard = response.has_focus()
        && ui.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                || input.consume_key(egui::Modifiers::NONE, egui::Key::Space)
        });
    if response.clicked() || keyboard {
        open = !open;
        ui.data_mut(|data| data.insert_temp(id, open));
    }
    let hover_t = danmo_ui::widgets::motion::hover(
        ui.ctx(),
        id.with("hover"),
        response.hovered(),
        theme.motion.hover,
    );
    if hover_t > 0.0 {
        let fill = theme.palette.surface_inset_hover.gamma_multiply(hover_t);
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(theme.radius.button), fill);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            egui::CornerRadius::same(theme.radius.button),
            Stroke::new(2.0, theme.palette.focus_ring),
            egui::StrokeKind::Inside,
        );
    }
    let turn = danmo_ui::widgets::motion::toggle(
        ui.ctx(),
        id.with("chevron"),
        open,
        theme.motion.disclosure,
    );
    Icon::ChevronRight.paint_rotated(
        ui.painter(),
        egui::Rect::from_center_size(
            egui::pos2(rect.left() + 14.0, rect.center().y),
            Vec2::splat(12.0),
        ),
        theme.palette.label_tertiary,
        turn * std::f32::consts::FRAC_PI_2,
    );
    let galley = ui.painter().layout_no_wrap(
        title.to_owned(),
        theme.font_id(TextRole::Body),
        theme.palette.label_secondary,
    );
    ui.painter().galley(
        egui::pos2(rect.left() + 26.0, rect.center().y - galley.size().y / 2.0),
        galley,
        theme.palette.label_secondary,
    );
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, title));

    let fade =
        danmo_ui::widgets::motion::toggle(ui.ctx(), id.with("fade"), open, theme.motion.disclosure);
    if !open {
        return None;
    }
    ui.add_space(2.0);
    let inner = ui
        .scope(|ui| {
            ui.set_width(ui.available_width());
            ui.set_opacity(fade);
            content(ui)
        })
        .inner;
    ui.add_space(4.0);
    Some(inner)
}

fn todo_label(status: &str) -> &'static str {
    match status {
        "in_progress" => t!("进行中"),
        "completed" => t!("完成"),
        "cancelled" => t!("取消"),
        _ => t!("未开始"),
    }
}

fn plan_copy_text(plan: &PlanDoc) -> String {
    let mut sections: Vec<String> = Vec::new();
    if !plan.name.trim().is_empty() {
        sections.push(format!("# {}", plan.name.trim()));
    }
    if !plan.overview.trim().is_empty() {
        sections.push(plan.overview.trim().to_owned());
    }
    if !plan.plan.trim().is_empty() {
        sections.push(plan.plan.trim().to_owned());
    }
    if !plan.todos.is_empty() {
        let mut list = format!("## {}", t!("待办清单"));
        for todo in &plan.todos {
            if todo.status == "cancelled" {
                list.push_str(&format!("\n- [ ] ~~{}~~", todo.content));
            } else {
                let mark = if todo.status == "completed" { "x" } else { " " };
                list.push_str(&format!("\n- [{mark}] {}", todo.content));
            }
        }
        sections.push(list);
    }
    sections.join("\n\n")
}

fn plan_execute_prefill(plan: &PlanDoc) -> String {
    let body = plan_copy_text(plan);
    if body.is_empty() {
        return String::new();
    }
    format!(
        "{}\n\n{body}",
        t!("请按以下计划执行。已退出计划模式，开始实现。")
    )
}

/// File-mutating tools fold into one per-path card, as the reference session
/// view's `CurrentFileToolGroup` does (`session-view/src/tools/files.rs`).
/// `+N -M` from a unified patch, as the reference file rows show.
fn diff_counts(patch: &str) -> (usize, usize) {
    let mut add = 0;
    let mut del = 0;
    for line in patch.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            add += 1;
        } else if line.starts_with('-') {
            del += 1;
        }
    }
    (add, del)
}

fn is_read_tool(name: &str) -> bool {
    matches!(name, "read" | "read_file" | "view" | "view_file")
}

fn is_file_tool(name: &str) -> bool {
    matches!(
        name,
        "edit" | "edit_file" | "multiedit" | "write" | "write_file" | "patch" | "apply_patch"
    )
}

fn usage_summary_from_events(events: &[EventDto]) -> UsageSummary {
    let mut summary = UsageSummary::default();
    let mut turn_ids: HashSet<String> = HashSet::new();
    for event in events.iter().filter(|event| event.kind == "llm.usage") {
        let prompt = event.payload["promptTokens"].as_i64().unwrap_or(0);
        let completion = event.payload["completionTokens"].as_i64().unwrap_or(0);
        summary.prompt_tokens += prompt;
        summary.completion_tokens += completion;
        summary.total_tokens += event.payload["totalTokens"]
            .as_i64()
            .unwrap_or(prompt + completion);
        summary.cache_read_tokens += event.payload["cacheReadTokens"].as_i64().unwrap_or(0);
        summary.cache_creation_tokens += event.payload["cacheCreationTokens"].as_i64().unwrap_or(0);
        summary.call_count += 1;
        summary.max_prompt_tokens = summary.max_prompt_tokens.max(prompt);
        if let Some(turn_id) = event.turn_id.as_deref().filter(|id| !id.is_empty()) {
            turn_ids.insert(turn_id.to_owned());
        }
    }
    summary.turn_count = turn_ids.len() as i64;
    if summary.turn_count > 0 {
        summary.avg_turn_tokens = summary.total_tokens / summary.turn_count;
    }
    summary
}

fn cache_hit_percent_for_counts(
    prompt_tokens: i64,
    cache_read_tokens: i64,
    cache_creation_tokens: i64,
) -> Option<i64> {
    if prompt_tokens <= 0 {
        return None;
    }
    if cache_read_tokens <= 0 && cache_creation_tokens <= 0 {
        return None;
    }
    Some(
        ((cache_read_tokens as f64 / prompt_tokens as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as i64,
    )
}

fn cache_hit_percent(summary: &UsageSummary) -> Option<i64> {
    cache_hit_percent_for_counts(
        summary.prompt_tokens,
        summary.cache_read_tokens,
        summary.cache_creation_tokens,
    )
}

fn push_usage_total(list: &mut Vec<(String, i64)>, name: &str, total: i64) {
    if let Some(entry) = list.iter_mut().find(|(key, _)| key == name) {
        entry.1 += total;
    } else {
        list.push((name.to_owned(), total));
    }
}

fn usage_for_turn(usage: Option<&SessionUsageDto>, events: &[EventDto], turn_id: &str) -> UsageRow {
    if let Some(row) = usage.and_then(|usage| usage.turns.iter().find(|row| row.ref_id == turn_id))
    {
        return row.clone();
    }
    let mut row = UsageRow {
        ref_id: turn_id.to_owned(),
        ..Default::default()
    };
    for event in events
        .iter()
        .filter(|event| event.kind == "llm.usage" && event.turn_id.as_deref() == Some(turn_id))
    {
        let prompt = event.payload["promptTokens"].as_i64().unwrap_or(0);
        let completion = event.payload["completionTokens"].as_i64().unwrap_or(0);
        row.prompt_tokens += prompt;
        row.completion_tokens += completion;
        row.total_tokens += event.payload["totalTokens"]
            .as_i64()
            .unwrap_or(prompt + completion);
        row.cache_read_tokens += event.payload["cacheReadTokens"].as_i64().unwrap_or(0);
        row.call_count += 1;
        row.max_prompt_tokens = row.max_prompt_tokens.max(prompt);
        if let Some(model) = event.payload["model"].as_str() {
            row.model = model.to_owned();
        }
    }
    row
}

fn duration_for_turn(events: &[EventDto], turn_id: &str) -> Option<i64> {
    let start = events
        .iter()
        .find(|event| event.kind == "turn.started" && event.turn_id.as_deref() == Some(turn_id))
        .and_then(|event| event.created_at.as_deref())
        .and_then(crate::trajectory::parse_ms)?;
    let end = events
        .iter()
        .rev()
        .find(|event| {
            matches!(
                event.kind.as_str(),
                "turn.ended" | "turn.failed" | "turn.cancelled"
            ) && event.turn_id.as_deref() == Some(turn_id)
        })
        .and_then(|event| event.created_at.as_deref())
        .and_then(crate::trajectory::parse_ms)?;
    Some(((end - start).max(0)) / 1000)
}
fn merged_tool_summary(events: &[EventDto], event: &EventDto) -> String {
    let direct = tool_summary(event);
    if !direct.is_empty() {
        return direct;
    }
    let key = tool_key(event);
    events
        .iter()
        .rev()
        .filter(|other| other.kind.starts_with("tool.") && tool_key(other) == key)
        .map(tool_summary)
        .find(|summary| !summary.is_empty())
        .unwrap_or_default()
}

fn merged_tool_input(events: &[EventDto], event: &EventDto) -> Option<serde_json::Value> {
    if let Some(input) = event.payload.get("input") {
        return Some(input.clone());
    }
    let key = tool_key(event);
    events
        .iter()
        .rev()
        .filter(|other| other.kind.starts_with("tool.") && tool_key(other) == key)
        .find_map(|other| other.payload.get("input").cloned())
}

fn render_ask_user_tool(
    ui: &mut egui::Ui,
    theme: &Theme,
    event: &EventDto,
    input: Option<&serde_json::Value>,
    output: &str,
    status: ToolStatus,
    outcome: Option<&RequestOutcome>,
) {
    let question = input
        .and_then(|input| input.get("question"))
        .and_then(serde_json::Value::as_str)
        .filter(|question| !question.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| payload_str(event, "description"));
    if !question.is_empty() {
        tool_section_label(ui, theme, t!("问题"));
        ui.add(
            egui::Label::new(
                RichText::new(question)
                    .font(theme.font_id(TextRole::Body))
                    .color(theme.palette.label_primary),
            )
            .wrap(),
        );
    }

    let empty_options = Vec::new();
    let options = input
        .and_then(|input| input.get("options"))
        .and_then(serde_json::Value::as_array)
        .unwrap_or(&empty_options);
    if !options.is_empty() {
        tool_section_label(ui, theme, t!("选项"));
        let default_option = input
            .and_then(|input| input.get("defaultOption"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        for option in options.iter().filter_map(serde_json::Value::as_str) {
            let answered = !output.trim().is_empty() && output.trim() == option;
            let is_default = option == default_option;
            ui.horizontal_top(|ui| {
                let (slot, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(20.0), egui::Sense::hover());
                if answered {
                    Icon::Check.paint(
                        ui.painter(),
                        egui::Rect::from_center_size(slot.center(), egui::Vec2::splat(13.0)),
                        theme.palette.accent,
                    );
                } else {
                    ui.painter().circle_stroke(
                        slot.center(),
                        5.0,
                        Stroke::new(
                            1.3,
                            if is_default {
                                theme.palette.accent
                            } else {
                                theme.palette.label_quaternary
                            },
                        ),
                    );
                }
                if is_default {
                    Badge::new(t!("默认"))
                        .tone(Tone::Accent)
                        .bordered(false)
                        .show(ui);
                }
                ui.add(
                    egui::Label::new(
                        RichText::new(option)
                            .font(theme.font_id(TextRole::Caption))
                            .color(if answered {
                                theme.palette.label_primary
                            } else {
                                theme.palette.label_secondary
                            }),
                    )
                    .wrap(),
                );
            });
            ui.add_space(2.0);
        }
    }

    if let Some(fields) = input
        .and_then(|input| input.get("form_fields").or_else(|| input.get("formFields")))
        .and_then(serde_json::Value::as_array)
    {
        if !fields.is_empty() {
            tool_section_label(ui, theme, t!("填写内容"));
            for field in fields {
                let label = field
                    .get("label")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(t!("字段"));
                let placeholder = field
                    .get("placeholder")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let required = field
                    .get("required")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                egui::Frame::new()
                    .fill(theme.palette.surface_inset)
                    .corner_radius(egui::CornerRadius::same(theme.radius.button))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(label)
                                    .font(theme.font_id(TextRole::Body))
                                    .color(theme.palette.label_primary),
                            );
                            if required {
                                ui.label(
                                    RichText::new(t!("必填"))
                                        .font(theme.font_id(TextRole::Caption))
                                        .color(theme.palette.danger),
                                );
                            }
                        });
                        if !placeholder.is_empty() {
                            ui.label(
                                RichText::new(placeholder)
                                    .font(theme.font_id(TextRole::Caption))
                                    .color(theme.palette.label_tertiary),
                            );
                        }
                    });
                ui.add_space(4.0);
            }
        }
    }

    if !output.trim().is_empty() {
        tool_section_label(ui, theme, t!("回答"));
        egui::Frame::new()
            .fill(theme.palette.accent_surface)
            .corner_radius(egui::CornerRadius::same(theme.radius.button))
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(output)
                            .font(theme.font_id(TextRole::Body))
                            .color(theme.palette.label_primary),
                    )
                    .wrap(),
                );
            });
    } else {
        let (label, color) = match outcome {
            Some(RequestOutcome::Dismissed) => (t!("已忽略"), theme.palette.label_tertiary),
            Some(RequestOutcome::Expired) => (t!("已失效"), theme.palette.label_tertiary),
            Some(RequestOutcome::Answered(_)) => (t!("已回答"), theme.palette.label_secondary),
            _ if matches!(status, ToolStatus::Pending | ToolStatus::Running) => {
                (t!("等待用户回答"), theme.palette.accent)
            }
            _ => ("", theme.palette.label_tertiary),
        };
        if !label.is_empty() {
            ui.add_space(6.0);
            ui.label(
                RichText::new(label)
                    .font(theme.font_id(TextRole::Caption))
                    .color(color),
            );
        }
    }
}
fn tool_section_label(ui: &mut egui::Ui, theme: &Theme, label: &str) {
    ui.add_space(6.0);
    ui.label(
        RichText::new(label)
            .font(theme.font_id(TextRole::Caption))
            .color(theme.palette.label_tertiary),
    );
    ui.add_space(4.0);
}

fn render_tool_input(ui: &mut egui::Ui, theme: &Theme, input: &serde_json::Value) {
    tool_section_label(ui, theme, t!("输入"));
    if let Some(fields) = input.as_object().filter(|fields| !fields.is_empty()) {
        for (key, value) in fields {
            let value = match value {
                serde_json::Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            ui.horizontal_top(|ui| {
                ui.add_sized(
                    [96.0, 18.0],
                    egui::Label::new(
                        RichText::new(key)
                            .font(theme.font_id(TextRole::MonoSmall))
                            .color(theme.palette.label_tertiary),
                    )
                    .truncate(),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(crate::modules::truncate(value.as_str(), 240))
                            .font(theme.font_id(TextRole::Caption))
                            .color(theme.palette.label_secondary),
                    )
                    .wrap(),
                );
            });
            ui.add_space(2.0);
        }
    } else {
        let raw = serde_json::to_string_pretty(input).unwrap_or_default();
        render_tool_text_block(ui, theme, &raw, false);
    }
}

fn render_tool_text_block(ui: &mut egui::Ui, theme: &Theme, text: &str, error: bool) {
    let palette = theme.palette;
    egui::Frame::new()
        .fill(if error {
            palette.danger_surface
        } else {
            palette.surface_inset
        })
        .corner_radius(egui::CornerRadius::same(theme.radius.button))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::vertical()
                .max_height(220.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let color = if error {
                        palette.danger
                    } else {
                        palette.label_secondary
                    };
                    let mut job = egui::text::LayoutJob::default();
                    job.wrap.max_width = ui.available_width();
                    job.wrap.break_anywhere = true;
                    job.append(
                        text,
                        0.0,
                        egui::TextFormat {
                            font_id: theme.font_id(TextRole::MonoSmall),
                            color,
                            ..Default::default()
                        },
                    );
                    ui.add(egui::Label::new(job).selectable(true));
                });
        });
    ui.add_space(4.0);
}

fn tool_path(event: &EventDto) -> String {
    for key in ["path", "filePath", "file"] {
        if let Some(value) = event.payload.get("input").and_then(|input| input.get(key)) {
            if let Some(text) = value.as_str() {
                if !text.is_empty() {
                    return text.to_owned();
                }
            }
        }
        let value = payload_str(event, key);
        if !value.is_empty() {
            return value;
        }
    }
    tool_summary(event)
}

fn payload_number(event: &EventDto, key: &str) -> Option<i64> {
    event.payload.get(key).and_then(serde_json::Value::as_i64)
}

fn compact_tokens(value: i64) -> String {
    crate::modules::format_compact(value)
}

fn context_trim_label(event: &EventDto) -> String {
    let mut parts = Vec::new();
    if let Some(removed) = payload_number(event, "messagesRemoved").filter(|value| *value > 0) {
        parts.push(t!("移除 {} 条消息").replace("{}", &removed.to_string()));
    }
    if let Some(freed) = payload_number(event, "tokensFreed").filter(|value| *value > 0) {
        parts.push(t!("释放 {} tokens").replace("{}", &compact_tokens(freed)));
    }
    let title = t!("已整理较早上下文");
    if parts.is_empty() {
        title.to_owned()
    } else {
        format!("{title} · {}", parts.join(" · "))
    }
}

fn context_compaction_label(event: &EventDto) -> String {
    let mut parts = Vec::new();
    if let Some(turns) = payload_number(event, "turnsCompacted") {
        parts.push(t!("压缩 {} 轮").replace("{}", &turns.to_string()));
    }
    if let (Some(before), Some(after)) = (
        payload_number(event, "tokensBefore"),
        payload_number(event, "tokensAfter"),
    ) {
        parts.push(format!(
            "{} → {} tokens",
            compact_tokens(before),
            compact_tokens(after)
        ));
    }
    let title = t!("已生成深度摘要");
    if parts.is_empty() {
        title.to_owned()
    } else {
        format!("{title} · {}", parts.join(" · "))
    }
}

fn system_event_metrics(ui: &mut egui::Ui, theme: &Theme, event: &EventDto, summary: bool) {
    if let (Some(before), Some(after)) = (
        payload_number(event, "messagesBefore"),
        payload_number(event, "messagesAfter"),
    ) {
        system_event_metric(ui, theme, t!("消息"), &format!("{before} → {after}"));
    }
    if let (Some(before), Some(after)) = (
        payload_number(event, "tokensBefore"),
        payload_number(event, "tokensAfter"),
    ) {
        system_event_metric(
            ui,
            theme,
            t!("Token 用量"),
            &format!("{} → {}", compact_tokens(before), compact_tokens(after)),
        );
    }
    if summary {
        let retain = payload_str(event, "retainFromTurnId");
        if !retain.is_empty() {
            system_event_metric(ui, theme, t!("保留起点"), &retain);
        }
    } else {
        let reason = context_trim_reason(event);
        if !reason.is_empty() {
            system_event_metric(ui, theme, t!("原因"), &reason);
        }
    }
}

fn context_trim_reason(event: &EventDto) -> String {
    let reason = payload_str(event, "reason");
    match reason.as_str() {
        "context_pressure" => t!("上下文接近阈值").to_owned(),
        "post_summary" => t!("摘要后继续整理").to_owned(),
        "emergency_pressure" => t!("上下文空间不足").to_owned(),
        "overflow_post_summary" | "context_overflow" => t!("上下文溢出后压缩重试").to_owned(),
        _ => reason,
    }
}

fn system_event_metric(ui: &mut egui::Ui, theme: &Theme, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        ui.label(
            RichText::new(label)
                .font(theme.font_id(TextRole::Caption))
                .color(theme.palette.label_tertiary),
        );
        ui.label(
            RichText::new(value)
                .font(theme.font_id(TextRole::Caption))
                .color(theme.palette.label_secondary),
        );
    });
}

fn is_process_kind(kind: &str) -> bool {
    kind.starts_with("tool.")
        || matches!(
            kind,
            "agent.thinking" | "context.trimmed" | "context.compacted" | "capability.activated"
        )
}

fn is_noise(kind: &str) -> bool {
    matches!(
        kind,
        "turn.started"
            | "turn.ended"
            | "turn.failed"
            | "turn.cancelled"
            | "session.completed"
            | "step.started"
            | "step.ended"
            | "llm.usage"
            | "permission.decided"
            | "tool.args.repaired"
    )
}

fn tool_key(event: &EventDto) -> String {
    let call = payload_str(event, "callId");
    if !call.is_empty() {
        return call;
    }
    let name = payload_str(event, "name");
    format!("{name}@{}", event.turn_id.clone().unwrap_or_default())
}

/// Stable UI identity across pending/running/completed lifecycle events.
/// Using the latest event seq here resets expansion and focus on every update.
fn tool_view_id(event: &EventDto) -> String {
    format!("native-tool-{}", tool_key(event))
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
    for key in ["description", "summary", "path"] {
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
    let cancelled = ["status", "error"]
        .iter()
        .filter_map(|key| event.payload.get(*key).and_then(serde_json::Value::as_str))
        .any(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "cancelled" | "canceled"
            )
        });
    if cancelled || kind.contains("cancel") {
        return ToolStatus::Cancelled;
    }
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
    } else if kind.contains("running") || kind.contains("call") || kind.contains("start") {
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
        "" => t!("未知"),
        "paused" => t!("已暂停"),
        "pausing" => t!("正在暂停"),
        "running" => t!("运行中"),
        "completed" | "done" => t!("已完成"),
        "failed" | "error" => t!("失败"),
        "cancelled" | "canceled" => t!("已取消"),
        "timeout" => t!("超时"),
        "blocked" => t!("受阻"),
        "idle" | "active" => t!("空闲"),
        other => other,
    }
}

fn file_tree_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    node: &FileNodeDto,
    depth: usize,
    expanded: bool,
    selected: bool,
    filter_active: bool,
) -> egui::Response {
    let height = 30.0;
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
    let hovered = response.hovered();
    if response.clicked() {
        response.request_focus();
    }
    let radius = egui::CornerRadius::same(theme.radius.row);
    if selected {
        ui.painter()
            .rect_filled(rect, radius, theme.palette.control_fill);
    } else if hovered {
        ui.painter()
            .rect_filled(rect, radius, theme.palette.surface_inset_hover);
    }
    let indent = depth as f32 * 14.0;
    let chevron_x = rect.left() + 4.0 + indent;
    if node.is_dir {
        Icon::ChevronRight.paint_rotated(
            ui.painter(),
            egui::Rect::from_center_size(
                egui::Pos2::new(chevron_x + 7.0, rect.center().y),
                Vec2::splat(12.0),
            ),
            theme.palette.label_tertiary,
            if expanded {
                std::f32::consts::FRAC_PI_2
            } else {
                0.0
            },
        );
    }
    let icon_x = chevron_x + 19.0;
    let icon = if node.is_dir {
        Icon::Folder
    } else {
        DocumentKind::from_path(&node.path).icon()
    };
    icon.paint(
        ui.painter(),
        egui::Rect::from_center_size(
            egui::Pos2::new(icon_x + 7.0, rect.center().y),
            Vec2::splat(15.0),
        ),
        if selected {
            theme.palette.label_primary
        } else {
            theme.palette.label_tertiary
        },
    );

    let label_x = icon_x + 21.0;
    let size = (!node.is_dir && rect.width() >= 260.0).then(|| human_size(node.size));
    let size_width = size.as_ref().map_or(0.0, |size| {
        ui.painter()
            .layout_no_wrap(
                size.clone(),
                theme.font_id(TextRole::Caption),
                theme.palette.label_tertiary,
            )
            .size()
            .x
            + 12.0
    });
    let label_width = (rect.right() - 8.0 - size_width - label_x).max(0.0);
    let label = clamp_text_width(ui, &node.name, &theme.font_id(TextRole::Body), label_width);
    ui.painter().text(
        egui::Pos2::new(label_x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        theme.font_id(TextRole::Body),
        if selected || node.is_dir {
            theme.palette.label_primary
        } else {
            theme.palette.label_secondary
        },
    );
    if let Some(size) = size {
        ui.painter().text(
            egui::Pos2::new(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            size,
            theme.font_id(TextRole::Caption),
            theme.palette.label_tertiary,
        );
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::ListItem, true, selected, node.name.clone())
    });
    let hover = if filter_active {
        node.path.as_str()
    } else {
        node.name.as_str()
    };
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(hover)
}

fn clamp_text_width(ui: &egui::Ui, text: &str, font: &egui::FontId, max_width: f32) -> String {
    let ell_w = ui.ctx().fonts_mut(|fonts| fonts.glyph_width(font, '…'));
    let mut used = 0.0;
    let mut out = String::new();
    for ch in text.chars() {
        let width = ui.ctx().fonts_mut(|fonts| fonts.glyph_width(font, ch));
        if used + width + ell_w > max_width {
            out.push('…');
            break;
        }
        used += width;
        out.push(ch);
    }
    out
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

struct SessionGroup<'a> {
    id: String,
    name: String,
    sessions: Vec<&'a SessionDto>,
}

fn project_display_name(project: &ProjectDto) -> String {
    let name = project.name.trim();
    if !name.is_empty() {
        return name.to_owned();
    }
    if !project.directory.trim().is_empty() {
        if let Some(base) = std::path::Path::new(&project.directory)
            .file_name()
            .and_then(|base| base.to_str())
        {
            if !base.is_empty() {
                return base.to_owned();
            }
        }
    }
    t!("未命名项目 · {}").replace("{}", &short_id(&project.id))
}

fn short_id(id: &str) -> String {
    let chars: Vec<char> = id.chars().collect();
    let start = chars.len().saturating_sub(6);
    chars[start..].iter().collect()
}

fn session_groups<'a>(
    sessions: &'a [SessionDto],
    projects: &[ProjectDto],
) -> Vec<SessionGroup<'a>> {
    let mut by_project: HashMap<&str, Vec<&'a SessionDto>> = HashMap::new();
    for session in sessions {
        by_project
            .entry(session.project_id.as_deref().unwrap_or("__none__"))
            .or_default()
            .push(session);
    }
    for list in by_project.values_mut() {
        list.sort_by(|a, b| {
            b.created_at
                .as_deref()
                .unwrap_or("")
                .cmp(a.created_at.as_deref().unwrap_or(""))
        });
    }

    let mut ordered: Vec<&ProjectDto> = projects.iter().collect();
    ordered.sort_by_key(|project| project.name.to_lowercase());

    let mut groups = Vec::new();
    for project in ordered {
        let list = by_project.remove(project.id.as_str()).unwrap_or_default();
        groups.push(SessionGroup {
            id: project.id.clone(),
            name: project_display_name(project),
            sessions: list,
        });
    }
    if let Some(list) = by_project.remove("__none__") {
        groups.push(SessionGroup {
            id: "__none__".to_owned(),
            name: t!("未分组").to_owned(),
            sessions: list,
        });
    }
    let mut leftover: Vec<_> = by_project.into_iter().collect();
    leftover.sort_by_key(|(id, _)| id.to_lowercase());
    for (id, list) in leftover {
        groups.push(SessionGroup {
            id: id.to_owned(),
            name: id.to_owned(),
            sessions: list,
        });
    }
    groups
}

/// A short UTC modification stamp: "12-19 14:30".
fn file_modified_label(millis: i64) -> String {
    let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(millis / 1000) else {
        return String::new();
    };
    format!(
        "{:02}-{:02} {:02}:{:02}",
        dt.month() as u8,
        dt.day(),
        dt.hour(),
        dt.minute()
    )
}

fn human_size(size: i64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    }
}

/// A compact duration: "12s", "1m 05s", "2h 03m".
fn duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {:02}m", seconds / 3600, (seconds % 3600) / 60)
    }
}

/// Agent/tool payloads sometimes carry escaped newlines; unescape so markdown
/// headings and lists actually parse instead of showing literal \n.
fn unescape_newlines(s: &str) -> String {
    s.replace("\\n", "\n").replace("\\t", "\t")
}

/// Pull the human summary out of an internal `<session_result>{json}</session_result>`
/// envelope so the timeline never dumps raw protocol JSON.
fn clean_session_result(detail: &str) -> Option<String> {
    let start = detail.find("<session_result>")?;
    let end = detail.find("</session_result>")?;
    let json = detail.get(start + "<session_result>".len()..end)?;
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let summary = value.get("summary")?.as_str()?;
    Some(unescape_newlines(summary))
}

/// Replace any internal `<session_result>` envelope in prose with its human
/// summary (or drop it), so protocol JSON never reaches the timeline.
fn strip_session_result(text: &str) -> String {
    if !text.contains("<session_result>") {
        return text.to_owned();
    }
    match clean_session_result(text) {
        Some(summary) => {
            let start = text.find("<session_result>").unwrap_or(0);
            let end = text
                .find("</session_result>")
                .map(|i| i + "</session_result>".len())
                .unwrap_or(text.len());
            format!("{}{}{}", &text[..start], summary, &text[end..])
        }
        None => {
            let start = text.find("<session_result>").unwrap_or(0);
            let end = text
                .find("</session_result>")
                .map(|i| i + "</session_result>".len())
                .unwrap_or(text.len());
            format!("{}{}", &text[..start], &text[end..])
        }
    }
}

fn payload_str(event: &EventDto, key: &str) -> String {
    event
        .payload
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn payload_strings(event: &EventDto, key: &str) -> Vec<String> {
    event
        .payload
        .get(key)
        .and_then(serde_json::Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn payload_form_labels(event: &EventDto) -> Vec<String> {
    event
        .payload
        .get("formFields")
        .and_then(serde_json::Value::as_array)
        .map(|fields| {
            fields
                .iter()
                .filter_map(|field| field.get("label").and_then(serde_json::Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn pick_preview_image() -> Option<(Vec<u8>, String)> {
    let path = rfd::FileDialog::new()
        .add_filter("images", &["png", "jpg", "jpeg", "webp", "gif", "bmp"])
        .pick_file()?;
    let bytes = std::fs::read(&path).ok()?;
    let ext = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let mime = match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => "image/png",
    };
    Some((bytes, mime.to_owned()))
}

fn file_preview(ctx: &egui::Context, content: &FileContentDto) -> FilePreview {
    let lower = content.path.to_ascii_lowercase();
    if lower.ends_with(".doc") || lower.ends_with(".xls") || lower.ends_with(".ppt") {
        return FilePreview::Error(
            t!("旧版 Office 格式请另存为 .docx / .xlsx / .pptx 后查看。").to_owned(),
        );
    }
    if lower.ends_with(".csv") || lower.ends_with(".tsv") {
        return FilePreview::Text(Box::new(CodeView::new(
            content.content.clone(),
            Language::Plain,
        )));
    }
    let bytes = if content.binary {
        match decode_file_data_url(&content.content) {
            Ok(bytes) => bytes,
            Err(error) => return FilePreview::Error(error),
        }
    } else {
        content.content.as_bytes().to_vec()
    };
    match DocumentKind::from_path(&content.path) {
        DocumentKind::Markdown => FilePreview::Markdown {
            preview: Box::new(MarkdownView::new(content.content.clone()).selectable(true)),
            source: Box::new(CodeView::new(
                content.content.clone(),
                Language::from_path(&content.path),
            )),
            show_source: false,
        },
        DocumentKind::Pdf => PdfView::from_bytes(bytes)
            .map(|mut view| {
                view.set_show_thumbnails(false);
                view.set_host_chrome(true);
                FilePreview::Pdf(Box::new(view))
            })
            .unwrap_or_else(|error| FilePreview::Error(error.to_string())),
        DocumentKind::Word => WordView::from_bytes(bytes)
            .map(|view| {
                FilePreview::Word(Box::new(
                    view.with_image_picker(pick_preview_image)
                        .read_only()
                        .host_chrome(true),
                ))
            })
            .unwrap_or_else(|error| FilePreview::Error(error.to_string())),
        DocumentKind::Sheet => SheetView::from_bytes(bytes)
            .map(|view| FilePreview::Sheet(Box::new(view.read_only())))
            .unwrap_or_else(|error| FilePreview::Error(error.to_string())),
        DocumentKind::Slides => SlidesView::from_bytes(bytes)
            .map(|view| {
                FilePreview::Slides(Box::new(
                    view.with_image_picker(pick_preview_image).read_only(),
                ))
            })
            .unwrap_or_else(|error| FilePreview::Error(error.to_string())),
        DocumentKind::Image { .. } => ImageView::from_bytes(ctx, bytes)
            .map(|view| FilePreview::Image(Box::new(view)))
            .unwrap_or_else(|error| FilePreview::Error(error.to_string())),
        DocumentKind::Code { .. } => FilePreview::Code {
            view: Box::new(CodeView::new(
                content.content.clone(),
                Language::from_path(&content.path),
            )),
            kind: DocumentKind::from_path(&content.path),
        },
        DocumentKind::Other => {
            if content.binary {
                FilePreview::Binary
            } else if lower.ends_with(".txt") {
                FilePreview::Text(Box::new(CodeView::new(
                    content.content.clone(),
                    Language::Plain,
                )))
            } else {
                FilePreview::Code {
                    view: Box::new(CodeView::new(
                        content.content.clone(),
                        Language::from_path(&content.path),
                    )),
                    kind: DocumentKind::from_path(&content.path),
                }
            }
        }
    }
}

fn decode_file_data_url(input: &str) -> Result<Vec<u8>, String> {
    let (_, encoded) = input
        .split_once(";base64,")
        .ok_or_else(|| t!("文件内容不是有效的 base64 data URL").to_owned())?;
    crate::attach::decode_base64(encoded)
}

fn demo_files(path: &str) -> Vec<FileNodeDto> {
    match path {
        "" => vec![
            FileNodeDto {
                name: "samples".to_owned(),
                path: "samples".to_owned(),
                is_dir: true,
                size: 0,
            },
            FileNodeDto {
                name: "src".to_owned(),
                path: "src".to_owned(),
                is_dir: true,
                size: 0,
            },
            FileNodeDto {
                name: "README.md".to_owned(),
                path: "README.md".to_owned(),
                is_dir: false,
                size: 42,
            },
            FileNodeDto {
                name: "notes.txt".to_owned(),
                path: "notes.txt".to_owned(),
                is_dir: false,
                size: 12,
            },
        ],
        "src" => vec![
            FileNodeDto {
                name: "main.rs".to_owned(),
                path: "src/main.rs".to_owned(),
                is_dir: false,
                size: 64,
            },
            FileNodeDto {
                name: "lib.rs".to_owned(),
                path: "src/lib.rs".to_owned(),
                is_dir: false,
                size: 20,
            },
        ],
        "samples" => vec![
            FileNodeDto {
                name: "sample.pdf".to_owned(),
                path: "samples/sample.pdf".to_owned(),
                is_dir: false,
                size: 1,
            },
            FileNodeDto {
                name: "sample.docx".to_owned(),
                path: "samples/sample.docx".to_owned(),
                is_dir: false,
                size: 1,
            },
            FileNodeDto {
                name: "sample.xlsx".to_owned(),
                path: "samples/sample.xlsx".to_owned(),
                is_dir: false,
                size: 1,
            },
            FileNodeDto {
                name: "sample.pptx".to_owned(),
                path: "samples/sample.pptx".to_owned(),
                is_dir: false,
                size: 1,
            },
            FileNodeDto {
                name: "architecture.png".to_owned(),
                path: "samples/architecture.png".to_owned(),
                is_dir: false,
                size: 1,
            },
            FileNodeDto {
                name: "preview.html".to_owned(),
                path: "samples/preview.html".to_owned(),
                is_dir: false,
                size: 1,
            },
        ],
        _ => Vec::new(),
    }
}

fn demo_file_content(path: &str) -> Option<FileContentDto> {
    let binary = match path {
        "samples/sample.pdf" => Some((
            "sample.pdf",
            "application/pdf",
            include_bytes!("../../../danmo-ui/assets/samples/sample.pdf").as_slice(),
        )),
        "samples/sample.docx" => Some((
            "sample.docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            include_bytes!("../../../danmo-ui/assets/samples/sample.docx").as_slice(),
        )),
        "samples/sample.xlsx" => Some((
            "sample.xlsx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            include_bytes!("../../../danmo-ui/assets/samples/sample.xlsx").as_slice(),
        )),
        "samples/sample.pptx" => Some((
            "sample.pptx",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            include_bytes!("../../../danmo-ui/assets/samples/sample.pptx").as_slice(),
        )),
        "samples/architecture.png" => Some((
            "architecture.png",
            "image/png",
            include_bytes!("../../../danmo-ui/assets/samples/architecture.png").as_slice(),
        )),
        _ => None,
    };
    if let Some((name, mime, bytes)) = binary {
        return Some(FileContentDto {
            name: name.to_owned(),
            path: path.to_owned(),
            size: bytes.len() as i64,
            modified: 0,
            content_type: mime.to_owned(),
            content: format!("data:{mime};base64,{}", crate::attach::encode_base64(bytes)),
            binary: true,
            revision: String::new(),
        });
    }
    let (name, content) = match path {
        "README.md" => (
            "README.md",
            "# Native 文件预览\n\n这是 demo 文件，来自 File Stage 切片。",
        ),
        "src/main.rs" => (
            "main.rs",
            "fn main() {\n    println!(\"hello from native\");\n}",
        ),
        "src/lib.rs" => ("lib.rs", "pub fn add(a: i32, b: i32) -> i32 { a + b }"),
        "notes.txt" => ("notes.txt", "notes from demo"),
        "samples/preview.html" => (
            "preview.html",
            "<!doctype html><html><body><h1>Native HTML Preview</h1><p>Open me in the browser panel.</p></body></html>",
        ),
        _ => return None,
    };
    Some(FileContentDto {
        name: name.to_owned(),
        path: path.to_owned(),
        size: content.len() as i64,
        modified: 0,
        content_type: "text/plain".to_owned(),
        content: content.to_owned(),
        binary: false,
        revision: String::new(),
    })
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
            kind: "tool.pending".to_owned(),
            payload: serde_json::json!({
                "callId": "call-demo-1",
                "name": "read_file",
                "description": "README.md",
                "input": { "path": "README.md" },
                "status": "pending"
            }),
            created_at: Some("2026-12-08T12:04:20Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 4,
            kind: "tool.completed".to_owned(),
            payload: serde_json::json!({
                "callId": "call-demo-1",
                "name": "read_file",
                "description": "README.md",
                "input": { "path": "README.md" },
                "output": "已读取 240 行",
                "status": "completed"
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
        EventDto {
            seq: 6,
            kind: "permission.ask".to_owned(),
            payload: serde_json::json!({
                "approvalId": "demo-approval-1",
                "tool": "shell",
                "description": "执行 cargo test --workspace",
                "reason": "会运行本地命令并写入 target/",
                "scopeOptions": ["once", "session"]
            }),
            created_at: Some("2026-12-08T12:04:40Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 7,
            kind: "tool.running".to_owned(),
            payload: serde_json::json!({
                "callId": "demo-ask-1",
                "name": "ask_user",
                "description": "要现在开始第一步吗？",
                "status": "running",
                "input": {
                    "question": "要现在开始第一步吗？",
                    "options": ["开始", "稍后"],
                    "defaultOption": "开始"
                }
            }),
            created_at: Some("2026-12-08T12:04:50Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 8,
            kind: "ask_user.pending".to_owned(),
            payload: serde_json::json!({
                "askId": "demo-ask-1",
                "question": "要现在开始第一步吗？",
                "options": ["开始", "稍后"],
                "defaultOption": "开始"
            }),
            created_at: Some("2026-12-08T12:04:50Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 9,
            kind: "tool.completed".to_owned(),
            turn_id: Some("turn-1".to_owned()),
            payload: serde_json::json!({
                "callId": "call-demo-3",
                "name": "edit_file",
                "status": "completed",
                "input": { "path": "native/src/app.rs" },
                "output": "@@ -1,3 +1,4 @@\n line\n-old\n+new\n+extra\n"
            }),
            created_at: Some("2026-12-08T12:05:10Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 10,
            kind: "tool.completed".to_owned(),
            turn_id: Some("turn-1".to_owned()),
            payload: serde_json::json!({
                "callId": "call-demo-4",
                "name": "edit_file",
                "status": "completed",
                "input": { "path": "native/src/app.rs" },
                "output": "@@ -10,2 +10,3 @@\n a\n-b\n+c\n+d\n"
            }),
            created_at: Some("2026-12-08T12:05:20Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 11,
            kind: "tool.completed".to_owned(),
            turn_id: Some("turn-1".to_owned()),
            payload: serde_json::json!({
                "callId": "call-demo-5",
                "name": "write_file",
                "status": "completed",
                "input": { "path": "native/src/plan.rs" },
                "output": "created"
            }),
            created_at: Some("2026-12-08T12:05:30Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 12,
            kind: "tool.completed".to_owned(),
            turn_id: Some("turn-1".to_owned()),
            payload: serde_json::json!({
                "callId": "call-demo-6",
                "name": "delegate_agent",
                "status": "completed",
                "agentId": "reviewer",
                "goal": "审查 native 布局改动",
                "input": { "agent_id": "reviewer", "goal": "审查 native 布局改动" },
                "output": "LGTM"
            }),
            created_at: Some("2026-12-08T12:05:40Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 13,
            kind: "delegate.started".to_owned(),
            turn_id: Some("turn-1".to_owned()),
            payload: serde_json::json!({
                "callId": "call-demo-6",
                "childTurnId": "turn-child",
                "agentId": "reviewer",
                "goal": "审查 native 布局改动"
            }),
            created_at: Some("2026-12-08T12:05:41Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 14,
            kind: "agent.message".to_owned(),
            turn_id: Some("turn-child".to_owned()),
            payload: serde_json::json!({ "text": "专家：布局与原版一致，建议补看板视图。" }),
            created_at: Some("2026-12-08T12:05:50Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 15,
            kind: "permission.ask".to_owned(),
            turn_id: Some("turn-child".to_owned()),
            payload: serde_json::json!({
                "approvalId": "demo-approval-2",
                "tool": "shell",
                "description": "专家请求运行 cargo clippy",
                "scopeOptions": ["once"]
            }),
            created_at: Some("2026-12-08T12:05:55Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 16,
            kind: "tool.completed".to_owned(),
            turn_id: Some("turn-1".to_owned()),
            payload: serde_json::json!({
                "callId": "call-demo-7",
                "name": "exec_shell",
                "status": "completed",
                "input": { "command": "cargo fmt --check" },
                "output": "ok"
            }),
            created_at: Some("2026-12-08T12:06:00Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 17,
            kind: "tool.completed".to_owned(),
            turn_id: Some("turn-1".to_owned()),
            payload: serde_json::json!({
                "callId": "call-demo-8",
                "name": "exec_shell",
                "status": "completed",
                "input": { "command": "cargo fmt --check" },
                "output": "ok"
            }),
            created_at: Some("2026-12-08T12:06:10Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 8,
            kind: "tool.completed".to_owned(),
            payload: serde_json::json!({
                "name": "create_plan",
                "output": "Plan (created)",
                "input": {
                    "name": "Native 迁移计划",
                    "overview": "先完成工作流壳，再接文件与计划面板",
                    "plan": "## 目标\n\n- 完成 native 壳\n- 接入文件 Stage",
                    "todos": [
                        {"content": "接入会话流", "status": "completed"},
                        {"content": "接入 Composer", "status": "completed"},
                        {"content": "接入文件 Stage", "status": "in_progress"},
                        {"content": "接入 Plan 面板", "status": "pending"}
                    ]
                }
            }),
            created_at: Some("2026-12-08T12:05:00Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 9,
            kind: "tool.running".to_owned(),
            turn_id: Some("turn-1".to_owned()),
            payload: serde_json::json!({
                "callId": "call-demo-9",
                "name": "browser_navigate",
                "input": { "url": "https://example.com/weather" }
            }),
            created_at: Some("2026-12-08T12:06:00Z".to_owned()),
            ..Default::default()
        },
        EventDto {
            seq: 10,
            kind: "tool.running".to_owned(),
            turn_id: Some("turn-1".to_owned()),
            payload: serde_json::json!({
                "callId": "call-demo-10",
                "name": "computer",
                "input": { "action": "screenshot" }
            }),
            created_at: Some("2026-12-08T12:07:00Z".to_owned()),
            ..Default::default()
        },
    ]
}

fn git_status_tone(status: &str) -> Tone {
    match status {
        "A" | "??" => Tone::Success,
        "M" | "R" | "C" => Tone::Warning,
        "D" => Tone::Danger,
        "U" => Tone::Danger,
        _ => Tone::Neutral,
    }
}

fn render_patch(ui: &mut egui::Ui, theme: &Theme, diff: &GitDiffDto) {
    if diff.binary {
        Notice::warning(t!("二进制文件"))
            .body(t!("该文件没有可显示的文本 diff。"))
            .show(ui);
        return;
    }
    if diff.untracked {
        Notice::info(t!("未跟踪文件"))
            .body(t!("该文件尚未加入 git，diff 显示的是完整内容。"))
            .show(ui);
        ui.add_space(6.0);
    }
    if !diff.error.is_empty() {
        Notice::danger(t!("Diff 不可用"))
            .body(diff.error.as_str())
            .show(ui);
        return;
    }
    if diff.truncated {
        Notice::warning(t!("Diff 已截断")).show(ui);
        ui.add_space(6.0);
    }

    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let mono = theme.font_id(TextRole::MonoSmall);
    for line in diff.patch.lines() {
        let (color, background) = if line.starts_with("+++") || line.starts_with("---") {
            (theme.palette.label_tertiary, egui::Color32::TRANSPARENT)
        } else if line.starts_with("@@") {
            (theme.palette.accent, theme.palette.accent_surface)
        } else if line.starts_with('+') {
            (theme.palette.diff_add, theme.palette.success_surface)
        } else if line.starts_with('-') {
            (theme.palette.diff_del, theme.palette.danger_surface)
        } else {
            (theme.palette.label_secondary, egui::Color32::TRANSPARENT)
        };
        job.append(
            &format!("{line}\n"),
            0.0,
            egui::TextFormat {
                font_id: mono.clone(),
                color,
                background,
                ..Default::default()
            },
        );
    }
    ui.add(
        egui::Label::new(job)
            .selectable(true)
            .wrap_mode(egui::TextWrapMode::Extend),
    );
}

fn demo_session_usage() -> SessionUsageDto {
    SessionUsageDto {
        summary: crate::api::UsageSummary {
            prompt_tokens: 90_526,
            completion_tokens: 922,
            total_tokens: 91_448,
            cache_read_tokens: 87_424,
            cache_creation_tokens: 3_200,
            call_count: 6,
            max_prompt_tokens: 15_974,
            turn_count: 2,
            avg_turn_tokens: 45_724,
        },
        turns: vec![
            UsageRow {
                ref_id: "turn-1".to_owned(),
                project_id: String::new(),
                session_id: "demo-1".to_owned(),
                model: "claude-sonnet-4.6".to_owned(),
                agent_id: "lead".to_owned(),
                prompt_tokens: 50_000,
                completion_tokens: 500,
                total_tokens: 50_500,
                cache_read_tokens: 48_000,
                cache_creation_tokens: 1_600,
                call_count: 3,
                max_prompt_tokens: 15_974,
                updated_at: "2026-12-08T12:04:30Z".to_owned(),
            },
            UsageRow {
                ref_id: "turn-2".to_owned(),
                project_id: String::new(),
                session_id: "demo-1".to_owned(),
                model: "claude-sonnet-4.6".to_owned(),
                agent_id: "reviewer".to_owned(),
                prompt_tokens: 40_526,
                completion_tokens: 422,
                total_tokens: 40_948,
                cache_read_tokens: 39_424,
                cache_creation_tokens: 1_600,
                call_count: 3,
                max_prompt_tokens: 12_880,
                updated_at: "2026-12-08T12:05:00Z".to_owned(),
            },
        ],
    }
}

fn demo_file_changes() -> Vec<FileChangeDto> {
    vec![FileChangeDto {
        seq: 12,
        turn_id: "turn-1".to_owned(),
        call_id: "call-demo-2".to_owned(),
        tool: "edit_file".to_owned(),
        path: "native/src/app.rs".to_owned(),
        op: "update".to_owned(),
        at: "2026-12-08T12:05:00Z".to_owned(),
        bytes: 2048,
        ..Default::default()
    }]
}

fn demo_changes() -> GitChangesDto {
    GitChangesDto {
        branch: "main".to_owned(),
        ahead: 1,
        has_remote: true,
        changes: vec![
            crate::api::GitFileChangeDto {
                status: "M".to_owned(),
                file: "README.md".to_owned(),
                orig_file: None,
                staged: false,
            },
            crate::api::GitFileChangeDto {
                status: "A".to_owned(),
                file: "src/main.rs".to_owned(),
                orig_file: None,
                staged: true,
            },
        ],
        ..Default::default()
    }
}

fn demo_diff(path: &str, staged: bool) -> GitDiffDto {
    let patch = match path {
        "README.md" => "@@ -1,2 +1,2 @@\n # demo\n-hello old\n+hello from diff\n",
        "src/main.rs" => "@@ -0,0 +1,3 @@\n+fn main() {\n+    println!(\"hi\");\n+}\n",
        _ => "",
    };
    GitDiffDto {
        path: path.to_owned(),
        staged,
        patch: patch.to_owned(),
        ..Default::default()
    }
}

fn demo_memories() -> Vec<MemoryDto> {
    vec![
        MemoryDto {
            id: "mem-user-lang".to_owned(),
            scope: "user".to_owned(),
            scope_id: "user".to_owned(),
            key: "language".to_owned(),
            content: "回复使用中文；代码注释保持英文。".to_owned(),
            updated_at: "2026-12-08T10:00:00Z".to_owned(),
        },
        MemoryDto {
            id: "mem-project-ports".to_owned(),
            scope: "project".to_owned(),
            scope_id: "proj-demo".to_owned(),
            key: "dev-ports".to_owned(),
            content: "Rust 后端 7801；原生壳通过 DQ_BACKEND_URL 指向后端。".to_owned(),
            updated_at: "2026-12-08T11:00:00Z".to_owned(),
        },
    ]
}

fn demo_tables() -> Vec<TableInfoDto> {
    vec![TableInfoDto {
        scope: "project".to_owned(),
        scope_id: "proj-demo".to_owned(),
        table: "release_checklist".to_owned(),
        count: 2,
    }]
}

fn demo_table_rows(table: &str) -> Vec<TableRowDto> {
    vec![
        TableRowDto {
            scope: "project".to_owned(),
            scope_id: "proj-demo".to_owned(),
            table: table.to_owned(),
            key: "native-shell".to_owned(),
            data: serde_json::json!({ "status": "in_progress", "owner": "team" }),
            updated_at: "2026-12-08T11:30:00Z".to_owned(),
            revision: 1,
        },
        TableRowDto {
            scope: "project".to_owned(),
            scope_id: "proj-demo".to_owned(),
            table: table.to_owned(),
            key: "charts".to_owned(),
            data: serde_json::json!({ "status": "done", "owner": "team" }),
            updated_at: "2026-12-08T11:40:00Z".to_owned(),
            revision: 1,
        },
    ]
}

fn split_hunks(patch: &str) -> Vec<String> {
    let mut hunks: Vec<String> = Vec::new();
    for line in patch.lines() {
        if line.starts_with("@@") {
            hunks.push(String::new());
        }
        if let Some(last) = hunks.last_mut() {
            last.push_str(line);
            last.push('\n');
        }
    }
    hunks
}

fn relative_time(timestamp: Option<&str>) -> String {
    let Some(ts) = timestamp.and_then(crate::trajectory::parse_ms) else {
        return String::new();
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(ts);
    let delta = (now - ts).max(0);
    let minutes = delta / 60_000;
    let hours = minutes / 60;
    let days = hours / 24;
    if days >= 30 {
        t!("{}个月").replace("{}", &(days / 30).to_string())
    } else if days >= 1 {
        crate::i18n::fill(t!("{days}天"), &[("days", days.to_string())])
    } else if hours >= 1 {
        crate::i18n::fill(t!("{hours}小时"), &[("hours", hours.to_string())])
    } else if minutes >= 1 {
        crate::i18n::fill(t!("{minutes}分钟"), &[("minutes", minutes.to_string())])
    } else {
        "刚刚".to_owned()
    }
}

fn count_hunks(patch: &str) -> usize {
    patch.lines().filter(|line| line.starts_with("@@")).count()
}

fn dirs_download() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_owned());
    let dir = std::path::Path::new(&home).join("Downloads");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

enum TabMark {
    None,
    Dot(egui::Color32),
    Icon(Icon),
}

/// macOS reserves the native traffic-light cluster while the window is framed.
/// Fullscreen hides those buttons in a separate overlay, so the leading toggle
/// moves to a normal inset until the pointer reveals the menu bar.
fn macos_titlebar_leading_inset(fullscreen: bool) -> f32 {
    if fullscreen {
        12.0
    } else {
        92.0
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TabStyle {
    Session,
    Panel,
}

struct TabChipResponse {
    clicked: bool,
    closed: bool,
}

/// A caption button styled per platform: 46×40 flush segments on Windows,
/// compact ghost buttons elsewhere (macOS uses the native traffic lights instead).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn caption_button(ui: &mut egui::Ui, theme: &Theme, icon: Icon, label: &str, close: bool) -> bool {
    let windows = cfg!(target_os = "windows");
    let size = if windows {
        egui::Vec2::new(46.0, 40.0)
    } else {
        egui::Vec2::splat(28.0)
    };
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hovered = response.hovered();
    if hovered {
        let fill = if windows && close {
            theme.palette.danger
        } else {
            theme.palette.surface_inset
        };
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::ZERO, fill);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            egui::CornerRadius::same(4),
            egui::Stroke::new(2.0, theme.palette.focus_ring),
            egui::StrokeKind::Inside,
        );
    }
    let color = if windows && close && hovered {
        theme.palette.label_on_accent
    } else {
        theme.palette.label_primary
    };
    let glyph = if windows { 10.0 } else { 14.0 };
    icon.paint(
        ui.painter(),
        egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(glyph)),
        color,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let key_activate = response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    let response = Tooltip::new(label).show(&response);
    response.clicked() || key_activate
}

/// Borderless windows lose the OS resize border; resize from the content edges
/// without adding a foreground widget layer (which would swallow clicks).
#[cfg(not(target_os = "macos"))]
fn window_resize_handles(ctx: &egui::Context) {
    use egui::CursorIcon;
    use egui::ResizeDirection;
    let rect = ctx.content_rect();
    let edge = 5.0;
    let corner = 10.0;
    let direction_at = |pos: egui::Pos2| -> Option<(ResizeDirection, CursorIcon)> {
        let left = pos.x <= rect.left() + edge;
        let right = pos.x >= rect.right() - edge;
        let top = pos.y <= rect.top() + edge;
        let bottom = pos.y >= rect.bottom() - edge;
        let corner_left = pos.x <= rect.left() + corner;
        let corner_right = pos.x >= rect.right() - corner;
        match (left, right, top, bottom) {
            (_, _, true, _) if corner_left => {
                Some((ResizeDirection::NorthWest, CursorIcon::ResizeNwSe))
            }
            (_, _, true, _) if corner_right => {
                Some((ResizeDirection::NorthEast, CursorIcon::ResizeNeSw))
            }
            (_, _, _, true) if corner_left => {
                Some((ResizeDirection::SouthWest, CursorIcon::ResizeNeSw))
            }
            (_, _, _, true) if corner_right => {
                Some((ResizeDirection::SouthEast, CursorIcon::ResizeNwSe))
            }
            (_, _, true, _) => Some((ResizeDirection::North, CursorIcon::ResizeVertical)),
            (_, _, _, true) => Some((ResizeDirection::South, CursorIcon::ResizeVertical)),
            (true, _, _, _) => Some((ResizeDirection::West, CursorIcon::ResizeHorizontal)),
            (_, true, _, _) => Some((ResizeDirection::East, CursorIcon::ResizeHorizontal)),
            _ => None,
        }
    };
    if let Some(pos) = ctx.input(|input| input.pointer.hover_pos()) {
        if let Some((_, cursor)) = direction_at(pos) {
            ctx.set_cursor_icon(cursor);
        }
    }
    let pressed = ctx.input(|input| {
        input
            .pointer
            .any_pressed()
            .then(|| input.pointer.press_origin())
            .flatten()
    });
    if let Some(pos) = pressed {
        if let Some((direction, _)) = direction_at(pos) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
        }
    }
}

/// One tab, shared by the session strip and the right-panel strip. Selection
/// matches the demo sidebar: `accent_tint` wash and a primary label, with no
/// floating underline. The close control is reserved in the width and painted
/// on hover or focus.
fn centred_lane(ui: &mut egui::Ui, centre_y: f32, width: f32, height: f32) -> egui::Ui {
    let (allocated, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let rect = egui::Rect::from_center_size(
        egui::pos2(allocated.center().x, centre_y),
        egui::vec2(width, height),
    );
    ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    )
}

#[allow(clippy::too_many_arguments)]
fn tab_chip(
    ui: &mut egui::Ui,
    theme: &Theme,
    active: bool,
    label: &str,
    mark: TabMark,
    trailing: Option<String>,
    close_label: &str,
    closable: bool,
    style: TabStyle,
) -> TabChipResponse {
    let font = if active {
        theme.medium_font(theme.font_id(TextRole::Nav).size)
    } else {
        theme.font_id(TextRole::Nav)
    };
    let measure_font = theme.medium_font(theme.font_id(TextRole::Nav).size);
    let full_text = if let Some(trailing) = trailing.filter(|value| !value.is_empty()) {
        format!("{label} {trailing}")
    } else {
        label.to_owned()
    };
    let max_text = match style {
        TabStyle::Session => 168.0,
        TabStyle::Panel => 128.0,
    };
    let text = clamp_text_width(ui, &full_text, &measure_font, max_text);
    let color = if active {
        theme.palette.label_primary
    } else {
        theme.palette.label_secondary
    };
    let galley = ui.painter().layout_no_wrap(text.clone(), font, color);
    let pad = 6.0;
    let gap = 6.0;
    let mark_w = match mark {
        TabMark::None => 0.0,
        TabMark::Dot(_) => 6.0,
        TabMark::Icon(_) => 16.0,
    };
    let mark_gap = if mark_w > 0.0 { gap } else { 0.0 };
    let close_w = if closable { 20.0 } else { 0.0 };
    let width = pad * 2.0
        + mark_w
        + mark_gap
        + galley.size().x
        + if closable { gap + close_w } else { 0.0 };
    let height = 28.0;
    let (rect, response) =
        ui.allocate_exact_size(egui::Vec2::new(width, height), egui::Sense::click());
    let active_id = response.id.with("tab-active");
    let was_active = ui
        .data(|data| data.get_temp::<bool>(active_id))
        .unwrap_or(false);
    if active && !was_active {
        response.scroll_to_me(None);
    }
    ui.data_mut(|data| data.insert_temp(active_id, active));
    let hovered = response.hovered() || response.has_focus();
    let painter = ui.painter();
    let radius = egui::CornerRadius::same(theme.radius.row);
    if active {
        painter.rect_filled(rect, radius, theme.palette.accent_tint);
    } else if hovered {
        painter.rect_filled(rect, radius, theme.palette.surface_inset);
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect.shrink(1.0),
            radius,
            Stroke::new(2.0, theme.palette.focus_ring),
            egui::StrokeKind::Inside,
        );
    }

    let center_y = rect.center().y;
    let mark_rect = egui::Rect::from_center_size(
        egui::Pos2::new(rect.left() + pad + mark_w / 2.0, center_y),
        egui::Vec2::new(mark_w, mark_w),
    );
    match mark {
        TabMark::None => {}
        TabMark::Dot(color) => {
            painter.circle_filled(mark_rect.center(), 3.0, color);
        }
        TabMark::Icon(icon) => {
            icon.paint(
                painter,
                mark_rect.shrink(1.0),
                if active || hovered {
                    theme.palette.label_primary
                } else {
                    theme.palette.label_tertiary
                },
            );
        }
    }
    painter.galley(
        egui::Pos2::new(
            rect.left() + pad + mark_w + mark_gap,
            center_y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );

    let mut closed = false;
    if closable {
        let close_rect = egui::Rect::from_center_size(
            egui::Pos2::new(rect.right() - pad - close_w / 2.0, center_y),
            egui::Vec2::splat(close_w),
        );
        let close = ui
            .interact(
                close_rect,
                response.id.with("tab-close"),
                egui::Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, close_label));
        let close = Tooltip::new(close_label).show(&close);
        let revealed = ui.rect_contains_pointer(rect)
            || response.has_focus()
            || close.hovered()
            || close.has_focus();
        if revealed {
            if close.hovered() {
                painter.rect_filled(
                    close_rect.shrink(2.0),
                    egui::CornerRadius::same(4),
                    theme.palette.surface_inset_hover,
                );
            }
            if close.has_focus() {
                painter.rect_stroke(
                    close_rect.shrink(1.0),
                    egui::CornerRadius::same(4),
                    Stroke::new(2.0, theme.palette.focus_ring),
                    egui::StrokeKind::Inside,
                );
            }
            Icon::Close.paint(
                painter,
                close_rect.shrink(5.0),
                if close.hovered() {
                    theme.palette.label_primary
                } else {
                    theme.palette.label_tertiary
                },
            );
        }
        let close_keyboard = close.has_focus()
            && ui.input(|input| {
                input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
            });
        closed = close.clicked() || close_keyboard;
    }
    let key_activate = response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
        });
    closed |= closable
        && response.has_focus()
        && ui.input(|input| {
            input.key_pressed(egui::Key::Delete) || input.key_pressed(egui::Key::Backspace)
        });
    closed |= closable && response.clicked_by(egui::PointerButton::Middle);
    let clicked = !closed && (response.clicked() || key_activate);
    let response = Tooltip::new(label).show(&response);
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, active, text.clone()));
    TabChipResponse { clicked, closed }
}

fn right_tab_icon(tab: usize) -> Icon {
    match tab {
        TAB_PLAN => Icon::Sparkles,
        TAB_FILES => Icon::FileText,
        TAB_MEMORY => Icon::List,
        TAB_TABLES => Icon::Grid,
        TAB_CHANGES => Icon::GitBranch,
        TAB_TERMINAL => Icon::Terminal,
        TAB_TRAJECTORY => Icon::Code,
        TAB_BROWSER => Icon::ExternalLink,
        _ => Icon::Sliders,
    }
}

fn right_tab_label(tab: usize) -> &'static str {
    match tab {
        TAB_PLAN => t!("计划"),
        TAB_FILES => t!("文件"),
        TAB_MEMORY => t!("记忆"),
        TAB_TABLES => t!("表格"),
        TAB_CHANGES => t!("变更"),
        TAB_TERMINAL => t!("终端"),
        TAB_TRAJECTORY => t!("轨迹"),
        TAB_BROWSER => t!("浏览器"),
        _ => t!("检查器"),
    }
}

struct SearchProviderMeta {
    value: &'static str,
    label: &'static str,
    needs_key: bool,
    needs_base: bool,
    optional_base: bool,
    hint: &'static str,
    docs: Option<&'static str>,
}

const SEARCH_PROVIDERS: [SearchProviderMeta; 10] = [
    SearchProviderMeta {
        value: "duckduckgo",
        label: "DuckDuckGo (HTML)",
        needs_key: false,
        needs_base: false,
        optional_base: true,
        hint: "无需 API Key，开箱即用。",
        docs: None,
    },
    SearchProviderMeta {
        value: "bing",
        label: "Bing (HTML)",
        needs_key: false,
        needs_base: false,
        optional_base: false,
        hint: "无需 API Key，开箱即用。",
        docs: None,
    },
    SearchProviderMeta {
        value: "brave",
        label: "Brave Search",
        needs_key: true,
        needs_base: false,
        optional_base: false,
        hint: "需要在提供商处申请 API Key。",
        docs: Some("https://brave.com/search/api/"),
    },
    SearchProviderMeta {
        value: "tavily",
        label: "Tavily",
        needs_key: true,
        needs_base: false,
        optional_base: false,
        hint: "需要在提供商处申请 API Key。",
        docs: Some("https://tavily.com/"),
    },
    SearchProviderMeta {
        value: "bocha",
        label: "Bocha",
        needs_key: true,
        needs_base: false,
        optional_base: false,
        hint: "需要在提供商处申请 API Key。",
        docs: Some("https://open.bochaai.com/"),
    },
    SearchProviderMeta {
        value: "metaso",
        label: "Metaso",
        needs_key: true,
        needs_base: false,
        optional_base: false,
        hint: "需要在提供商处申请 API Key。",
        docs: Some("https://metaso.cn/"),
    },
    SearchProviderMeta {
        value: "searxng",
        label: "SearXNG",
        needs_key: false,
        needs_base: true,
        optional_base: false,
        hint: "自托管搜索 — 填写你的 SearXNG 实例地址。",
        docs: Some("https://docs.searxng.org/"),
    },
    SearchProviderMeta {
        value: "baidu",
        label: "Baidu AI Search",
        needs_key: true,
        needs_base: false,
        optional_base: false,
        hint: "需要在提供商处申请 API Key。",
        docs: Some("https://cloud.baidu.com/product/qianfan"),
    },
    SearchProviderMeta {
        value: "volcengine",
        label: "Volcengine Ark",
        needs_key: true,
        needs_base: false,
        optional_base: false,
        hint: "需要在提供商处申请 API Key。",
        docs: Some("https://console.volcengine.com/ark"),
    },
    SearchProviderMeta {
        value: "sofya",
        label: "Sofya",
        needs_key: true,
        needs_base: false,
        optional_base: false,
        hint: "需要在提供商处申请 API Key。",
        docs: Some("https://sofya.co/"),
    },
];

fn search_provider_meta(provider: &str) -> &'static SearchProviderMeta {
    SEARCH_PROVIDERS
        .iter()
        .find(|meta| meta.value == provider)
        .unwrap_or(&SEARCH_PROVIDERS[0])
}

const ALLOWLIST_ALPINE: &[&str] = &["dl-cdn.alpinelinux.org", "*.alpinelinux.org"];
const ALLOWLIST_DEBIAN: &[&str] = &["deb.debian.org", "security.debian.org", "*.debian.org"];
const ALLOWLIST_NPM: &[&str] = &["registry.npmjs.org", "*.npmjs.org", "registry.yarnpkg.com"];
const ALLOWLIST_GO: &[&str] = &["proxy.golang.org", "sum.golang.org"];
const ALLOWLIST_PYTHON: &[&str] = &["pypi.org", "*.pythonhosted.org", "files.pythonhosted.org"];
const ALLOWLIST_CRATES: &[&str] = &["crates.io", "index.crates.io", "static.crates.io"];
const ALLOWLIST_GITHUB: &[&str] = &[
    "github.com",
    "api.github.com",
    "*.githubusercontent.com",
    "codeload.github.com",
];

const ALLOWLIST_DEV_DEPS: &[&str] = &[
    "dl-cdn.alpinelinux.org",
    "*.alpinelinux.org",
    "deb.debian.org",
    "security.debian.org",
    "*.debian.org",
    "registry.npmjs.org",
    "*.npmjs.org",
    "registry.yarnpkg.com",
    "proxy.golang.org",
    "sum.golang.org",
    "pypi.org",
    "*.pythonhosted.org",
    "files.pythonhosted.org",
    "github.com",
    "api.github.com",
    "*.githubusercontent.com",
    "codeload.github.com",
];

const ALLOWLIST_WEB_SEARCH: &[&str] = &[
    "duckduckgo.com",
    "html.duckduckgo.com",
    "*.duckduckgo.com",
    "www.bing.com",
    "bing.com",
    "api.search.brave.com",
    "search.brave.com",
    "www.google.com",
    "google.com",
    "*.google.com",
    "www.baidu.com",
    "baidu.com",
    "api.tavily.com",
];

fn rt_value<'a>(root: &'a serde_json::Value, path: &str) -> Option<&'a serde_json::Value> {
    path.split('.').try_fold(root, |value, key| value.get(key))
}

fn rt_bool(root: &serde_json::Value, path: &str, default: bool) -> bool {
    rt_value(root, path)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(default)
}

fn rt_i64(root: &serde_json::Value, path: &str, default: i64) -> i64 {
    rt_value(root, path)
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(default)
}

fn rt_f64(root: &serde_json::Value, path: &str, default: f64) -> f64 {
    rt_value(root, path)
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(default)
}

fn rt_string(root: &serde_json::Value, path: &str, default: &str) -> String {
    rt_value(root, path)
        .and_then(serde_json::Value::as_str)
        .unwrap_or(default)
        .to_owned()
}

fn rt_string_list(root: &serde_json::Value, path: &str) -> Vec<String> {
    rt_value(root, path)
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn rt_set(root: &mut serde_json::Value, path: &str, value: serde_json::Value) {
    let parts: Vec<&str> = path.split('.').collect();
    set_json_path(root, &parts, value);
}

fn set_json_path(root: &mut serde_json::Value, parts: &[&str], value: serde_json::Value) {
    let Some((head, rest)) = parts.split_first() else {
        *root = value;
        return;
    };
    if !root.is_object() {
        *root = serde_json::Value::Object(serde_json::Map::new());
    }
    let object = root.as_object_mut().expect("object");
    if rest.is_empty() {
        object.insert((*head).to_owned(), value);
        return;
    }
    let child = object
        .entry((*head).to_owned())
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    set_json_path(child, rest, value);
}

#[allow(clippy::too_many_arguments)]
fn runtime_slider_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    path: &str,
    runtime: &mut serde_json::Value,
    min: f32,
    max: f32,
    step: f32,
    suffix: &str,
) {
    let mut value = rt_i64(runtime, path, min as i64) as f32;
    let mut changed = false;
    crate::modules::setting_row(ui, theme, label, "", |ui| {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 70.0).max(80.0);
            if Slider::new(&mut value)
                .range(min, max)
                .step(step)
                .show_value(false)
                .width(width)
                .show(ui)
                .changed()
            {
                changed = true;
            }
            ui.label(
                RichText::new(format!("{}{suffix}", value.round() as i64))
                    .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::MonoSmall))
                    .color(theme.palette.label_secondary),
            );
        });
    });
    if changed {
        rt_set(runtime, path, serde_json::json!(value.round() as i64));
    }
}

#[allow(clippy::too_many_arguments)]
fn runtime_number_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    path: &str,
    runtime: &mut serde_json::Value,
    min: f32,
    max: f32,
    step: f32,
) {
    runtime_slider_row(ui, theme, label, path, runtime, min, max, step, "");
}

struct CompactionWatermarks {
    in_turn: f64,
    light_target: f64,
    after_turn: f64,
    summary_target: f64,
}

impl CompactionWatermarks {
    fn from_runtime(runtime: &serde_json::Value) -> Self {
        let in_turn = rt_f64(runtime, "compaction.triggerRatio", 0.80);
        let in_turn = if in_turn > 0.0 && in_turn <= 1.0 {
            in_turn
        } else {
            0.80
        };
        let light_target = rt_f64(runtime, "compaction.lowWaterRatio", 0.50);
        let light_target = if light_target > 0.0 && light_target < in_turn {
            light_target
        } else {
            0.50_f64.min(in_turn * 0.75)
        };
        let ratio = |path, default| {
            let value = rt_f64(runtime, path, default);
            if value > 0.0 && value < 1.0 {
                value
            } else {
                default
            }
        };
        let after_turn = ratio("compaction.afterTurnRatio", 0.65).min(in_turn);
        let summary_target = ratio("compaction.targetRatio", 0.30).min(after_turn * 0.9);
        Self {
            in_turn,
            light_target,
            after_turn,
            summary_target,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn runtime_ratio_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    description: &str,
    path: &str,
    runtime: &mut serde_json::Value,
    effective: f64,
    max: f64,
) {
    // Whole-percent steps keep the persisted values and related bounds predictable.
    let max_percent = (max * 100.0 + 1e-8).floor().max(1.0) as f32;
    let mut percent = (effective * 100.0) as f32;
    let mut changed = false;
    crate::modules::setting_row(ui, theme, label, description, |ui| {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 60.0).max(80.0);
            changed = Slider::new(&mut percent)
                .range(1.0, max_percent)
                .step(1.0)
                .show_value(false)
                .width(width)
                .show(ui)
                .changed();
            ui.label(
                RichText::new(if changed {
                    format!("{percent:.0}%")
                } else {
                    format!("{}%", (effective * 1000.0).round() / 10.0)
                })
                .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::MonoSmall))
                .color(theme.palette.label_secondary),
            );
        });
    });
    if changed {
        rt_set(
            runtime,
            path,
            serde_json::json!(f64::from(percent.round()) / 100.0),
        );
    }
}

fn runtime_status_block(
    ui: &mut egui::Ui,
    theme: &Theme,
    title: &'static str,
    value: Option<&serde_json::Value>,
) {
    let Some(value) = value else {
        return;
    };
    let Some(object) = value.as_object() else {
        return;
    };
    if object.is_empty() {
        return;
    }
    ui.add_space(8.0);
    if let Some(error) = object.get("error").and_then(serde_json::Value::as_str) {
        let heading = format!("{}{}", crate::i18n::tr(title), t!("失败"));
        Notice::danger(heading.as_str()).body(error).show(ui);
        return;
    }
    ui.label(
        RichText::new(title)
            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
            .color(theme.palette.label_tertiary),
    );
    ui.add_space(4.0);
    for (key, label) in [
        ("available", "可用"),
        ("enabled", "已启用"),
        ("backend", "后端"),
        ("mode", "模式"),
        ("network", "网络"),
        ("platform", "平台"),
        ("engine", "引擎"),
        ("profile", "镜像配置"),
        ("tarPath", "镜像包"),
        ("path", "路径"),
        ("novncUrl", "noVNC"),
        ("degraded", "降级"),
        ("degradedReason", "降级原因"),
    ] {
        let Some(item) = object.get(key) else {
            continue;
        };
        if item.is_null() || item.as_str() == Some("") {
            continue;
        }
        if item.as_bool() == Some(false) && matches!(key, "degraded") {
            continue;
        }
        let text = match item {
            serde_json::Value::Bool(value) => {
                if *value {
                    "是".to_owned()
                } else {
                    "否".to_owned()
                }
            }
            serde_json::Value::String(value) => value.clone(),
            _ => item.to_string(),
        };
        if key == "novncUrl" && item.as_str().is_some_and(|url| url.starts_with("http")) {
            crate::modules::setting_row(ui, theme, crate::i18n::tr(label), "", |ui| {
                ui.hyperlink_to(t!("打开 noVNC"), text.as_str());
            });
        } else {
            crate::modules::info_row(ui, theme, crate::i18n::tr(label), text.as_str());
        }
        ui.add_space(4.0);
    }
}

fn tar_profile_present(status: &serde_json::Value, variants_key: &str) -> bool {
    status
        .get("environment")
        .and_then(|value| value.get(variants_key))
        .and_then(|value| value.as_array())
        .is_some_and(|variants| {
            variants.iter().any(|variant| {
                variant
                    .get("present")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    && variant
                        .get("recommended")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
            })
        })
}

fn format_size_bytes(bytes: i64) -> String {
    if bytes <= 0 {
        return "0 B".to_owned();
    }
    let units = ["B", "KB", "MB", "GB"];
    let mut size = bytes as f64;
    let mut index = 0;
    while size >= 1024.0 && index < units.len() - 1 {
        size /= 1024.0;
        index += 1;
    }
    if index == 0 {
        format!("{:.0} {}", size, units[index])
    } else {
        format!("{:.1} {}", size, units[index])
    }
}

fn demo_runtime() -> serde_json::Value {
    serde_json::json!({
        "autoApprove": false,
        "permissionMode": "interactive",
        "sandbox": {
            "enabled": true,
            "mode": "workspace-write",
            "network": "allow",
            "backend": "seatbelt",
            "allowlistDomains": [],
            "profile": "cli",
            "image": "",
            "tarPath": "",
            "workspaceMount": "",
            "resources": {"cpus": "", "memory": ""},
            "desktopWidth": 1024,
            "desktopHeight": 768,
            "desktopMaxShotEdge": 1024
        },
        "browser": {"enabled": true, "executablePath": "", "cdpUrl": ""},
        "computer": {"enabled": false, "target": "auto", "display": ""},
        "turn": {
            "doomLoopThreshold": 10,
            "maxStepsDefault": 200,
            "maxLLMFailures": 3,
            "llmHttpTimeoutSec": 600
        },
        "team": {"maxDelegationDepth": 3},
        "tools": {"maxOutputChars": 32768},
        "memory": {"readTopK": 10},
        "knowledge": {"searchTopK": 3, "chapterMaxTokens": 512, "vectorHybrid": false},
        "compaction": {
            "enabled": true,
            "model": "",
            "triggerRatio": 0.80,
            "lowWaterRatio": 0.50,
            "cutTokens": 20000,
            "afterTurnRatio": 0.65,
            "targetRatio": 0.30,
            "maxSummaryTokens": 6000,
            "toolTruncate": 4096,
            "keepRecentToolSteps": 3
        },
        "table": {
            "maxRowsPerUpsert": 50,
            "maxRowsPerTurn": 200,
            "maxRowsPerTable": 50000,
            "maxRowBytes": 65536,
            "maxTablesPerScope": 100,
            "queryDefaultLimit": 50,
            "queryMaxLimit": 200,
            "maxRowChars": 8000
        },
        "retention": {"historyMaxAgeDays": 0}
    })
}

fn demo_runtime_status() -> serde_json::Value {
    serde_json::json!({
        "sandbox": {
            "enabled": true,
            "mode": "workspace-write",
            "network": "allow",
            "backend": "seatbelt",
            "platform": "darwin",
            "degraded": false
        },
        "environment": {"backend": "local", "tarPresent": true},
        "browser": {"available": true, "enabled": true, "engine": "chrome"},
        "computer": {"available": true, "enabled": true, "platform": "darwin"}
    })
}

fn model_task_key(provider_id: &str, model_id: &str) -> String {
    format!("{provider_id}/{model_id}")
}

fn merge_provider_models(
    remote: Vec<crate::api::ProviderModelDto>,
    existing: &[crate::api::ProviderModelDto],
) -> Vec<crate::api::ProviderModelDto> {
    let mut out: Vec<crate::api::ProviderModelDto> = Vec::new();
    for mut model in remote {
        if let Some(previous) = existing.iter().find(|item| item.name == model.name) {
            model.enabled = previous.enabled;
        }
        out.push(model);
    }
    for model in existing {
        if !out.iter().any(|item| item.name == model.name) {
            out.push(model.clone());
        }
    }
    out
}

fn provider_preference(id: &str) -> usize {
    const COMMON: &[&str] = &[
        "deepseek",
        "openai",
        "anthropic",
        "google",
        "moonshotai",
        "alibaba",
        "zai",
        "minimax",
        "openrouter",
        "ollama",
    ];
    COMMON
        .iter()
        .position(|candidate| *candidate == id)
        .unwrap_or(COMMON.len())
}

fn available_provider_id(base: &str, existing: &[ModelProviderDto]) -> String {
    let base = if base.trim().is_empty() {
        "custom"
    } else {
        base.trim()
    };
    if !existing.iter().any(|provider| provider.id == base) {
        return base.to_owned();
    }
    for index in 2.. {
        let candidate = format!("{base}-{index}");
        if !existing.iter().any(|provider| provider.id == candidate) {
            return candidate;
        }
    }
    unreachable!()
}

fn demo_model_providers() -> Vec<ModelProviderDto> {
    vec![
        ModelProviderDto {
            id: "anthropic".into(),
            catalog_provider_id: "anthropic".into(),
            name: "Anthropic".into(),
            has_api_key: true,
            auth_method: "api-key".into(),
            base_url: "https://api.anthropic.com".into(),
            models: vec![
                crate::api::ProviderModelDto {
                    name: "claude-sonnet-4.6".into(),
                    enabled: true,
                    ..Default::default()
                },
                crate::api::ProviderModelDto {
                    name: "claude-haiku-4.5".into(),
                    enabled: true,
                    ..Default::default()
                },
                crate::api::ProviderModelDto {
                    name: "claude-opus-4.5".into(),
                    enabled: false,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
        ModelProviderDto {
            id: "deepseek".into(),
            catalog_provider_id: "deepseek".into(),
            name: "DeepSeek".into(),
            has_api_key: true,
            auth_method: "api-key".into(),
            base_url: "https://api.deepseek.com".into(),
            models: vec![crate::api::ProviderModelDto {
                name: "deepseek-flash".into(),
                enabled: true,
                ..Default::default()
            }],
            ..Default::default()
        },
    ]
}

fn render_traj_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    row: &trajectory::TrajRow,
    expanded: &mut HashSet<i64>,
) {
    let palette = theme.palette;
    let width = ui.available_width();
    let (rect, response) =
        ui.allocate_exact_size(egui::Vec2::new(width, 28.0), egui::Sense::click());
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(theme.radius.button),
            palette.surface_inset_hover,
        );
    }
    let has_detail = row.has_detail();
    let open = expanded.contains(&row.seq);

    // The tag is muted, so the row's text carries the weight; only a row that
    // is live or failed colours its tag.
    let tag_color = match row.state {
        RowState::Error => palette.danger,
        RowState::Pending | RowState::Running => palette.warning,
        RowState::Muted => palette.label_tertiary,
        RowState::Ok => palette.label_tertiary,
    };
    let tag = painter.layout_no_wrap(
        row.kind.tag().to_owned(),
        theme.font_id(TextRole::Caption),
        tag_color,
    );
    painter.galley(
        egui::Pos2::new(rect.left() + 8.0, rect.center().y - tag.size().y / 2.0),
        tag,
        tag_color,
    );

    let mut right = rect.right() - 6.0;
    if has_detail {
        let icon = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        icon.paint(
            painter,
            egui::Rect::from_center_size(
                egui::Pos2::new(right - 7.0, rect.center().y),
                egui::Vec2::splat(12.0),
            ),
            palette.label_quaternary,
        );
        right -= 18.0;
    }
    if row.state == RowState::Running {
        right -= 16.0;
    }

    let text = row.text.replace('\n', " ");
    let color = if row.kind == RowKind::System {
        palette.label_tertiary
    } else {
        palette.label_secondary
    };
    let x = rect.left() + 8.0 + 36.0;
    let galley = crate::modules::ellipsized(
        ui,
        text.as_str(),
        theme.font_id(TextRole::Caption),
        color,
        (right - x - 6.0).max(0.0),
    );
    painter.galley(
        egui::Pos2::new(x, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    if row.state == RowState::Running {
        danmo_ui::widgets::pulse_dot(
            ui,
            egui::Pos2::new(right + 8.0, rect.center().y),
            palette.accent,
            3.0,
        );
    }

    let mut response = response;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text.clone()));
    if has_detail {
        response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    if has_detail && response.clicked() && !expanded.remove(&row.seq) {
        expanded.insert(row.seq);
    }
    if has_detail && open {
        egui::Frame::new()
            .fill(palette.surface_inset)
            .corner_radius(egui::CornerRadius::same(theme.radius.button))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for line in row.detail.lines().take(60) {
                    ui.add(
                        egui::Label::new(
                            RichText::new(crate::modules::truncate(line, 160))
                                .font(theme.font_id(TextRole::MonoSmall))
                                .color(palette.label_secondary),
                        )
                        .selectable(true)
                        .wrap(),
                    );
                }
            });
    }
}

/// A root mention is a trailing token whose @ starts the draft or follows
/// whitespace. This deliberately leaves email addresses and mid-word @ alone.
fn workspace_root_mention_query(draft: &str) -> Option<(usize, String)> {
    let start = draft.rfind('@')?;
    if draft[..start]
        .chars()
        .last()
        .is_some_and(|character| !character.is_whitespace())
    {
        return None;
    }
    let query = &draft[start + 1..];
    if query.contains(char::is_whitespace) || query.contains('@') {
        return None;
    }
    Some((start, query.to_lowercase()))
}

fn insert_workspace_root_mention(draft: &mut String, start: usize, token: &str) {
    draft.truncate(start);
    draft.push_str(token);
    // A trailing space closes the query and lets the user continue typing.
    draft.push(' ');
}

/// The selected file root is encoded in the path itself: empty for main,
/// @alias for an accessible directory. Child paths keep the same prefix.
fn file_path_root(path: &str) -> &str {
    path.split('/')
        .next()
        .filter(|root| root.starts_with('@'))
        .unwrap_or("")
}

fn file_path_is_root(path: &str) -> bool {
    path.is_empty() || (!file_path_root(path).is_empty() && !path.contains('/'))
}

fn parent_file_path(path: &str) -> String {
    if file_path_is_root(path) {
        return if path.starts_with('@') {
            path.to_owned()
        } else {
            String::new()
        };
    }
    path.rsplit_once('/')
        .map(|(parent, _)| parent.to_owned())
        .unwrap_or_default()
}

/// A tool's path relative to the project directory, which is what the file
/// endpoints take. Absolute paths inside the project are trimmed; anything
/// else is passed through and the backend decides.
/// One turn's file changes aggregated per path in first-touch order: the
/// latest record wins, and a file created then deleted inside the turn drops
/// out, matching the checkpoint journal and the IM channel report.
fn turn_file_changes(changes: &[FileChangeDto], turn_id: &str) -> Vec<FileChangeDto> {
    let mut order: Vec<String> = Vec::new();
    let mut latest: HashMap<String, FileChangeDto> = HashMap::new();
    let mut created: HashSet<String> = HashSet::new();
    for change in changes.iter().filter(|change| change.turn_id == turn_id) {
        if change.path.is_empty() {
            continue;
        }
        if !latest.contains_key(&change.path) {
            order.push(change.path.clone());
        }
        if change.op == "create" {
            created.insert(change.path.clone());
        }
        latest.insert(change.path.clone(), change.clone());
    }
    order
        .into_iter()
        .filter_map(|path| {
            let change = latest.get(&path)?;
            if change.op == "delete" && created.contains(&path) {
                return None;
            }
            Some(change.clone())
        })
        .collect()
}

fn project_relative(path: &str, directory: &str) -> String {
    let path = path.replace('\\', "/");
    let directory = directory.replace('\\', "/");
    let directory = directory.trim_end_matches('/');
    let relative = if !directory.is_empty() && path.starts_with(directory) {
        path[directory.len()..].trim_start_matches('/')
    } else {
        path.trim_start_matches("./")
    };
    relative.to_owned()
}

#[cfg(test)]
mod app_tests {
    use super::*;

    fn project(name: &str, directory: &str, id: &str) -> ProjectDto {
        ProjectDto {
            id: id.to_owned(),
            name: name.to_owned(),
            directory: directory.to_owned(),
            created_at: None,
            ..Default::default()
        }
    }

    fn change(seq: i64, turn: &str, path: &str, op: &str) -> FileChangeDto {
        FileChangeDto {
            seq,
            turn_id: turn.to_owned(),
            path: path.to_owned(),
            op: op.to_owned(),
            tool: "edit".to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn turn_file_changes_keep_latest_op_per_path_in_first_touch_order() {
        let changes = vec![
            change(1, "t1", "b.rs", "create"),
            change(2, "t1", "a.rs", "update"),
            change(3, "t1", "b.rs", "update"),
            change(4, "t2", "c.rs", "update"),
        ];
        let listed = turn_file_changes(&changes, "t1");
        assert_eq!(
            listed.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
            vec!["b.rs", "a.rs"]
        );
        assert_eq!(listed[0].op, "update");
        assert_eq!(listed[0].seq, 3);
        assert!(turn_file_changes(&changes, "t2").len() == 1);
        assert!(turn_file_changes(&changes, "missing").is_empty());
    }

    #[test]
    fn turn_file_changes_drop_files_created_and_deleted_inside_the_turn() {
        let changes = vec![
            change(1, "t1", "tmp.rs", "create"),
            change(2, "t1", "tmp.rs", "delete"),
            change(3, "t1", "old.rs", "update"),
            change(4, "t1", "old.rs", "delete"),
        ];
        let listed = turn_file_changes(&changes, "t1");
        // tmp.rs never survived the turn; old.rs existed before it, so its
        // deletion stays visible.
        assert_eq!(
            listed.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
            vec!["old.rs"]
        );
        assert_eq!(listed[0].op, "delete");
    }

    #[test]
    fn demo_project_creation_keeps_trimmed_accessible_directories() {
        let ctx = Context::default();
        let mut app = NativeApp::demo(&ctx);
        app.project_name = " Accessible demo ".to_owned();
        app.project_directory = " /work ".to_owned();
        app.project_accessible_directories = vec![AccessibleDirectoryDto {
            id: " d1 ".to_owned(),
            alias: " docs ".to_owned(),
            path: " /docs ".to_owned(),
            description: " Reference material ".to_owned(),
            access: "read_write".to_owned(),
        }];

        app.create_project();

        let project = app.projects.last().expect("created demo project");
        assert_eq!(project.name, "Accessible demo");
        assert_eq!(project.directory, "/work");
        assert_eq!(project.accessible_directories.len(), 1);
        let directory = &project.accessible_directories[0];
        assert_eq!(directory.id, "d1");
        assert_eq!(directory.alias, "docs");
        assert_eq!(directory.path, "/docs");
        assert_eq!(directory.description, "Reference material");
        assert_eq!(directory.access, "read_write");
    }

    #[test]
    fn workspace_root_mentions_insert_tokens_without_catching_email() {
        assert_eq!(workspace_root_mention_query("@"), Some((0, String::new())));
        assert_eq!(
            workspace_root_mention_query("Read @do"),
            Some((5, "do".to_owned()))
        );
        assert_eq!(workspace_root_mention_query("mail@example.com"), None);
        assert_eq!(workspace_root_mention_query("hello @docs world"), None);

        let ctx = Context::default();
        let app = NativeApp::demo(&ctx);
        let roots = app.workspace_root_mentions();
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0].token, "@main");
        assert_eq!(roots[0].access, "read_write");
        assert_eq!(roots[1].token, "@docs");
        assert_eq!(roots[1].path, "/Users/nil.luo/Workspace/coding/docs");
        assert_eq!(roots[1].description, "共享参考资料");

        let mut draft = "Read @do".to_owned();
        let (start, _) = workspace_root_mention_query(&draft).expect("root query");
        insert_workspace_root_mention(&mut draft, start, "@docs");
        assert_eq!(draft, "Read @docs ");
    }

    #[test]
    fn accessible_file_root_switch_clears_navigation_and_selection() {
        let ctx = Context::default();
        let mut app = NativeApp::demo(&ctx);
        app.load_file("README.md".to_owned());
        app.files_path = "@docs/subdir".to_owned();
        app.files_filter = "readme".to_owned();
        app.files_loading = true;
        assert!(app.file_selected.is_some());
        assert!(app.file_preview.is_some());
        assert!(!app.file_raw.is_empty());

        app.handle_file_action(FileUiAction::SwitchRoot("@docs".to_owned()));

        assert_eq!(app.files_path, "@docs");
        assert!(!app.files_loading);
        assert!(app.files_filter.is_empty());
        assert!(app.file_selected.is_none());
        assert!(app.file_preview.is_none());
        assert!(app.file_raw.is_empty());
        assert_eq!(app.file_meta.size, 0);
        assert_eq!(app.file_meta.modified, 0);
        assert!(file_path_is_root(&app.files_path));

        app.load_files(String::new());
        app.handle_file_action(FileUiAction::OpenDir("src".to_owned()));
        assert!(app.files_expanded.contains("src"));
        assert_eq!(app.file_dirs["src"].len(), 2);
        app.handle_file_action(FileUiAction::OpenFile("src/main.rs".to_owned()));
        app.handle_file_action(FileUiAction::OpenDir("src".to_owned()));
        assert!(!app.files_expanded.contains("src"));
        assert_eq!(app.file_selected.as_deref(), Some("src/main.rs"));
        assert!(app.file_preview.is_some());
        assert_eq!(file_path_root("@docs/subdir/file.txt"), "@docs");
        assert_eq!(file_path_root("src/main.rs"), "");
    }

    #[test]
    fn stale_file_listing_does_not_replace_the_selected_root() {
        let ctx = Context::default();
        let mut app = NativeApp::demo(&ctx);
        let project_id = app.current_project().expect("demo project");
        app.files_path = "@docs".to_owned();
        app.files.clear();
        app.files_loading = true;

        app.apply_file_listing(
            &project_id,
            String::new(),
            vec![FileNodeDto {
                name: "stale-main".to_owned(),
                path: "stale-main".to_owned(),
                is_dir: true,
                size: 0,
            }],
        );
        assert!(app.files.is_empty());
        assert!(app.files_loading);

        app.apply_file_listing(
            &project_id,
            "@docs".to_owned(),
            vec![FileNodeDto {
                name: "guide.md".to_owned(),
                path: "@docs/guide.md".to_owned(),
                is_dir: false,
                size: 12,
            }],
        );
        assert_eq!(app.files.len(), 1);
        assert_eq!(app.files[0].path, "@docs/guide.md");
        assert!(!app.files_loading);
    }

    #[test]
    fn compaction_watermarks_match_runtime_defaults_and_effective_limits() {
        let defaults = CompactionWatermarks::from_runtime(&demo_runtime());
        assert_eq!((defaults.in_turn, defaults.light_target), (0.80, 0.50));
        assert_eq!((defaults.after_turn, defaults.summary_target), (0.65, 0.30));
        let configured = serde_json::json!({"compaction":{
            "triggerRatio":0.40, "lowWaterRatio":0.50, "afterTurnRatio":0.65, "targetRatio":0.70
        }});
        let effective = CompactionWatermarks::from_runtime(&configured);
        assert_eq!(effective.in_turn, 0.40);
        assert_eq!(effective.light_target, 0.40 * 0.75);
        assert_eq!(effective.after_turn, 0.40);
        assert_eq!(effective.summary_target, 0.40 * 0.90);
        assert_eq!(configured["compaction"]["targetRatio"], 0.70);
    }

    #[test]
    fn split_model_effort_handles_provider_slashes_and_unknown_tails() {
        assert_eq!(
            split_model_effort("anthropic/claude-sonnet-4.6/high"),
            (
                "anthropic/claude-sonnet-4.6".to_owned(),
                Some("high".to_owned())
            )
        );
        assert_eq!(
            split_model_effort("claude-sonnet-4.6"),
            ("claude-sonnet-4.6".to_owned(), None)
        );
        assert_eq!(
            split_model_effort("deepseek/deepseek-flash"),
            ("deepseek/deepseek-flash".to_owned(), None)
        );
        assert_eq!(split_model_effort("a/b/c"), ("a/b/c".to_owned(), None));
    }

    #[test]
    fn model_picker_label_uses_display_names_and_distinguishes_accounts() {
        let model = ModelDto {
            id: "kimi-code-plan-cn-2/k3.2-flash".into(),
            name: "K3.2 Flash".into(),
            provider_name: "Kimi 工作账号".into(),
            provider_account: "team@example.com".into(),
            ..Default::default()
        };
        assert_eq!(
            model_picker_label(&model),
            "K3.2 Flash · Kimi 工作账号 (team@example.com)"
        );
    }

    #[test]
    fn workbench_messages_append_to_composer_without_overwriting_or_auto_sending() {
        let ctx = egui::Context::default();
        let mut app = NativeApp::demo(&ctx);
        let project_id = app.current_project().unwrap();
        app.draft = "existing draft".into();
        let request = crate::modules::workbench::ComposerInsert {
            project_id,
            text: "续写当前章节".into(),
            skills: vec!["novel-workbench".into()],
        };
        app.insert_workbench_message(request.clone());
        app.insert_workbench_message(request);
        assert_eq!(app.draft, "existing draft\n\n续写当前章节\n\n续写当前章节");
        assert_eq!(app.summon_skills, vec!["novel-workbench"]);
        assert_eq!(app.current_module(), Module::Sessions);
        assert!(!app.sending);
    }

    #[test]
    fn empty_provider_list_finishes_settings_load() {
        let ctx = egui::Context::default();
        let mut app = NativeApp::demo(&ctx);
        app.settings_loading = true;
        app.settings_loaded = false;
        app.model_providers.clear();
        app.tx
            .send(Loaded::Settings {
                configs: Vec::new(),
                secret_storage: None,
            })
            .unwrap();
        app.drain();
        assert!(!app.settings_loading);
        assert!(app.settings_loaded);
        assert!(app.model_providers.is_empty());
    }

    #[test]
    fn sessions_install_new_and_empty_model_snapshots() {
        let ctx = egui::Context::default();
        let mut app = NativeApp::demo(&ctx);
        app.models.clear();
        app.send_model.clear();
        app.compose_model.clear();
        let model = ModelDto {
            id: "deepseek/deepseek-flash".into(),
            name: "DeepSeek V4.1 Flash 1214".into(),
            available_efforts: vec!["off".into(), "high".into()],
            ..Default::default()
        };
        app.tx
            .send(Loaded::Sessions {
                sessions: app.sessions.clone(),
                projects: app.projects.clone(),
                activity: Vec::new(),
                agents: app.agents.clone(),
                models: vec![model],
            })
            .unwrap();
        app.drain();
        assert_eq!(app.models.len(), 1);
        assert_eq!(app.models[0].id, "deepseek/deepseek-flash");

        app.tx
            .send(Loaded::Sessions {
                sessions: app.sessions.clone(),
                projects: app.projects.clone(),
                activity: Vec::new(),
                agents: app.agents.clone(),
                models: Vec::new(),
            })
            .unwrap();
        app.drain();
        assert!(app.models.is_empty());
    }

    #[test]
    fn select_session_restores_last_model_and_effort() {
        let ctx = egui::Context::default();
        let mut app = NativeApp::demo(&ctx);
        app.selected = None;
        app.select_session("demo-4".to_owned());
        assert_eq!(app.send_model, "deepseek/deepseek-flash");
        assert_eq!(app.effort, "high");
        assert_eq!(app.effective_model(), "deepseek/deepseek-flash/high");
    }

    #[test]
    fn select_session_falls_back_when_model_is_gone() {
        let ctx = egui::Context::default();
        let mut app = NativeApp::demo(&ctx);
        app.selected = None;
        app.select_session("demo-2".to_owned());
        assert_eq!(app.send_model, "claude-sonnet-4.6");
        assert_eq!(app.effort, "off");
    }

    #[test]
    fn composer_selection_persists_onto_session_and_restores() {
        let ctx = egui::Context::default();
        let mut app = NativeApp::demo(&ctx);
        app.selected = None;
        app.select_session("demo-1".to_owned());
        app.send_model = "claude-sonnet-4.6".to_owned();
        app.effort = "max".to_owned();
        app.persist_session_model();
        assert_eq!(
            app.sessions
                .iter()
                .find(|session| session.id == "demo-1")
                .unwrap()
                .model_id
                .as_deref(),
            Some("claude-sonnet-4.6/max")
        );
        app.select_session("demo-2".to_owned());
        app.select_session("demo-1".to_owned());
        assert_eq!(app.send_model, "claude-sonnet-4.6");
        assert_eq!(app.effort, "max");
    }

    #[test]
    fn project_name_falls_back_to_directory_then_id() {
        assert_eq!(
            project_display_name(&project("Danmo", "/tmp/x", "p1")),
            "Danmo"
        );
        assert_eq!(
            project_display_name(&project("", "/Users/me/coding/danmo-work", "p2")),
            "danmo-work"
        );
        assert_eq!(
            project_display_name(&project("", "", "proj-178412811056865000")),
            "未命名项目 · 865000"
        );
    }

    fn stream_event(seq: i64, kind: &str) -> EventDto {
        EventDto {
            seq,
            kind: kind.to_owned(),
            session_id: "demo-1".to_owned(),
            turn_id: Some("turn-1".to_owned()),
            payload: serde_json::json!({
                "callId": "call-1",
                "name": "read_file",
                "text": "message"
            }),
            ..Default::default()
        }
    }

    #[test]
    fn tool_identity_survives_lifecycle_events() {
        let pending = stream_event(10, "tool.pending");
        let running = stream_event(11, "tool.running");
        let completed = stream_event(12, "tool.completed");
        assert_eq!(tool_view_id(&pending), tool_view_id(&running));
        assert_eq!(tool_view_id(&running), tool_view_id(&completed));
        assert_eq!(tool_status(&running), ToolStatus::Running);
        assert_eq!(tool_status(&completed), ToolStatus::Completed);
        let mut running_with_summary = running.clone();
        running_with_summary.payload["description"] =
            serde_json::Value::String("README.md".to_owned());
        let completed_without_summary = stream_event(12, "tool.completed");
        assert_eq!(
            merged_tool_summary(
                &[running_with_summary, completed_without_summary.clone()],
                &completed_without_summary,
            ),
            "README.md"
        );
        let mut cancelled = stream_event(13, "tool.error");
        cancelled.payload["error"] = serde_json::Value::String("cancelled".to_owned());
        assert_eq!(tool_status(&cancelled), ToolStatus::Cancelled);
    }

    #[test]
    fn history_snapshot_is_installed_atomically_before_live_stream() {
        let ctx = Context::default();
        let mut app = NativeApp::demo(&ctx);
        app.events.clear();
        app.turns.clear();
        app.last_seq = 0;
        app.loading_session = true;
        app.tx
            .send(Loaded::Session {
                id: "demo-1".to_owned(),
                turns: vec![TurnDto {
                    id: "turn-1".to_owned(),
                    session_id: "demo-1".to_owned(),
                    status: "completed".to_owned(),
                    ..Default::default()
                }],
                pending: Vec::new(),
                events: vec![
                    stream_event(41, "user.message"),
                    stream_event(42, "agent.message"),
                ],
            })
            .unwrap();
        app.drain();
        assert!(!app.loading_session);
        assert_eq!(app.last_seq, 42);
        assert_eq!(app.events.len(), 2);
        assert_eq!(app.turns.len(), 1);
        assert_ne!(app.timeline_cache.seq, 42);
    }

    fn live_event(seq: i64, turn: &str, kind: &str, payload: serde_json::Value) -> EventDto {
        EventDto {
            seq,
            kind: kind.to_owned(),
            session_id: "demo-1".to_owned(),
            turn_id: Some(turn.to_owned()),
            payload,
            ..Default::default()
        }
    }

    #[test]
    fn live_child_turn_stays_out_of_root_timeline_and_keeps_root_state() {
        let ctx = Context::default();
        let mut app = NativeApp::demo(&ctx);
        app.events.clear();
        app.pending.clear();
        app.activity.clear();
        app.last_seq = 0;
        app.timeline_cache = TimelineCache::default();
        app.turns = vec![TurnDto {
            id: "turn-root".to_owned(),
            session_id: "demo-1".to_owned(),
            status: "running".to_owned(),
            agent_id: "lead".to_owned(),
            goal: "main goal".to_owned(),
            ..Default::default()
        }];
        let generation = app.stream_generation;
        for event in [
            live_event(
                1,
                "turn-root",
                "turn.started",
                serde_json::json!({"agentId": "lead", "goal": "main goal"}),
            ),
            live_event(
                2,
                "turn-root",
                "delegate.started",
                serde_json::json!({
                    "agentId": "reviewer",
                    "goal": "review child",
                    "childTurnId": "turn-child-live",
                    "callId": "call-live"
                }),
            ),
            live_event(
                3,
                "turn-child-live",
                "turn.started",
                serde_json::json!({"agentId": "reviewer", "goal": "review child"}),
            ),
            live_event(
                4,
                "turn-child-live",
                "agent.message",
                serde_json::json!({"text": "CHILD-ONLY-MARKER"}),
            ),
            live_event(
                5,
                "turn-root",
                "agent.message",
                serde_json::json!({"text": "ROOT-ONLY-MARKER"}),
            ),
        ] {
            app.tx
                .send(Loaded::Event {
                    id: "demo-1".to_owned(),
                    generation,
                    event,
                })
                .unwrap();
        }
        app.drain();

        assert_eq!(
            app.activity
                .get("demo-1")
                .and_then(|activity| activity.running_turn_id.as_deref()),
            Some("turn-root"),
            "child turn.started must not steal the root running turn"
        );
        let child = app
            .turns
            .iter()
            .find(|turn| turn.id == "turn-child-live")
            .expect("live child turn metadata");
        assert!(child.nested, "live child turn must be marked nested");
        assert_eq!(child.agent_id, "reviewer");
        assert_eq!(child.goal, "review child");
        assert_eq!(child.status, "running");

        app.ensure_timeline_cache();
        let child_links = app.timeline_cache.child_links.clone();
        assert_eq!(
            child_links.get("call-live").map(String::as_str),
            Some("turn-child-live")
        );
        let nested = app.timeline_nested_ids(&child_links);
        assert!(nested.contains("turn-child-live"));
        let root_keys: Vec<&str> = app
            .timeline_cache
            .groups
            .iter()
            .filter(|(key, _)| !nested.contains(key))
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(root_keys, vec!["turn-root"]);
        assert!(app
            .timeline_cache
            .groups
            .iter()
            .any(|(key, events)| key == "turn-child-live"
                && events.iter().any(|event| event.kind == "agent.message")));

        let session_status = |app: &NativeApp| {
            app.sessions
                .iter()
                .find(|session| session.id == "demo-1")
                .map(|session| session.status.clone())
                .unwrap_or_default()
        };
        app.tx
            .send(Loaded::Event {
                id: "demo-1".to_owned(),
                generation,
                event: live_event(
                    6,
                    "turn-child-live",
                    "turn.ended",
                    serde_json::json!({"status": "completed"}),
                ),
            })
            .unwrap();
        app.drain();
        assert_eq!(
            child_status(&app, "turn-child-live").as_deref(),
            Some("completed")
        );
        assert_eq!(session_status(&app), "running");
        assert_eq!(
            app.activity
                .get("demo-1")
                .and_then(|activity| activity.running_turn_id.as_deref()),
            Some("turn-root"),
            "child completion must not clear the root activity"
        );

        app.tx
            .send(Loaded::Event {
                id: "demo-1".to_owned(),
                generation,
                event: live_event(
                    7,
                    "turn-root",
                    "turn.ended",
                    serde_json::json!({"status": "completed"}),
                ),
            })
            .unwrap();
        app.drain();
        assert_eq!(session_status(&app), "completed");
        assert!(!app.activity.contains_key("demo-1"));
    }

    fn child_status(app: &NativeApp, turn_id: &str) -> Option<String> {
        app.turns
            .iter()
            .find(|turn| turn.id == turn_id)
            .map(|turn| turn.status.clone())
    }

    #[test]
    fn stale_stream_generation_cannot_mutate_or_stop_current_session() {
        let ctx = Context::default();
        let mut app = NativeApp::demo(&ctx);
        app.stream_generation = 7;
        app.stream_alive = true;
        app.last_seq = 20;
        let before = app.events.len();
        app.tx
            .send(Loaded::Event {
                id: "demo-1".to_owned(),
                generation: 6,
                event: stream_event(21, "agent.message"),
            })
            .unwrap();
        app.tx
            .send(Loaded::StreamEnded {
                id: "demo-1".to_owned(),
                generation: 6,
            })
            .unwrap();
        app.drain();
        assert_eq!(app.events.len(), before);
        assert_eq!(app.last_seq, 20);
        assert!(app.stream_alive);

        app.tx
            .send(Loaded::StreamEnded {
                id: "demo-1".to_owned(),
                generation: 7,
            })
            .unwrap();
        app.drain();
        assert!(!app.stream_alive);
    }

    #[test]
    fn reader_scroll_up_disables_follow_for_new_events() {
        use std::cell::RefCell;
        use std::rc::Rc;

        use egui_kittest::Harness;

        let app: Rc<RefCell<Option<NativeApp>>> = Rc::new(RefCell::new(None));
        let handle = app.clone();
        let mut harness = Harness::builder()
            .with_size([1280.0, 860.0])
            .build_ui(move |ui| {
                let mut guard = handle.borrow_mut();
                let app = guard.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
                app.show_ui(ui);
            });
        harness.step();
        {
            let mut guard = app.borrow_mut();
            let app = guard.as_mut().unwrap();
            app.activity.clear();
            app.pending.clear();
            app.turns.retain(|turn| turn.id == "turn-1");
            app.events = (1..=70)
                .map(|seq| EventDto {
                    seq,
                    kind: "user.message".to_owned(),
                    session_id: "demo-1".to_owned(),
                    turn_id: Some("turn-1".to_owned()),
                    payload: serde_json::json!({ "text": format!("History line {seq}") }),
                    ..Default::default()
                })
                .collect();
            app.last_seq = 70;
            app.timeline_cache = TimelineCache::default();
            app.timeline_follow = true;
            app.timeline_scroll_to_bottom = true;
        }
        harness.run_steps(5);
        assert!(app.borrow().as_ref().unwrap().timeline_follow);

        use egui_kittest::kittest::Queryable;
        harness.get_by_label("History line 1").scroll_to_me();
        harness.run_steps(30);
        assert!(!app.borrow().as_ref().unwrap().timeline_follow);
        let reading_rect = harness.get_by_label("History line 1").rect();

        {
            let mut guard = app.borrow_mut();
            let app = guard.as_mut().unwrap();
            app.last_seq = 71;
            app.events.push(stream_event(71, "agent.message"));
        }
        harness.run_steps(4);
        assert!(
            !app.borrow().as_ref().unwrap().timeline_follow,
            "new output re-enabled following while the reader was scrolled up"
        );
        let next_rect = harness.get_by_label("History line 1").rect();
        assert!(
            (reading_rect.top() - next_rect.top()).abs() < 0.5,
            "reading row moved when an event arrived: {reading_rect:?} -> {next_rect:?}"
        );
    }

    #[test]
    fn turn_footer_data_uses_usage_and_terminal_timestamps() {
        let mut usage_event = stream_event(50, "llm.usage");
        usage_event.payload = serde_json::json!({
            "promptTokens": 90,
            "completionTokens": 10,
            "cacheReadTokens": 3,
            "model": "test-model"
        });
        let usage = usage_for_turn(None, &[usage_event.clone()], "turn-1");
        assert_eq!(usage.total_tokens, 100);
        assert_eq!(usage.prompt_tokens, 90);
        assert_eq!(usage.completion_tokens, 10);
        assert_eq!(usage.cache_read_tokens, 3);
        assert_eq!(usage.call_count, 1);
        assert_eq!(usage.model, "test-model");

        let mut started = stream_event(51, "turn.started");
        started.created_at = Some("2026-12-12T00:00:00Z".to_owned());
        let mut ended = stream_event(52, "turn.ended");
        ended.created_at = Some("2026-12-12T00:00:05Z".to_owned());
        assert_eq!(duration_for_turn(&[started, ended], "turn-1"), Some(5));
    }

    #[test]
    fn timeline_cache_reuses_payload_groups_until_stream_changes() {
        let ctx = Context::default();
        let mut app = NativeApp::demo(&ctx);
        app.ensure_timeline_cache();
        let groups = app.timeline_cache.groups.as_ptr();
        let event_count = app.timeline_cache.event_len;
        app.ensure_timeline_cache();
        assert_eq!(groups, app.timeline_cache.groups.as_ptr());
        assert_eq!(event_count, app.timeline_cache.event_len);

        let seq = app.last_seq + 1;
        app.last_seq = seq;
        app.events.push(stream_event(seq, "agent.message"));
        app.ensure_timeline_cache();
        assert_eq!(app.timeline_cache.seq, seq);
        assert_eq!(app.timeline_cache.event_len, event_count + 1);
    }

    #[test]
    fn macos_titlebar_inset_clears_traffic_lights_until_fullscreen() {
        assert_eq!(macos_titlebar_leading_inset(false), 92.0);
        assert_eq!(macos_titlebar_leading_inset(true), 12.0);
    }

    #[test]
    fn right_panel_takes_the_remainder_beside_the_reading_column() {
        // Wide window: the centre keeps its 764pt outer reading target and the
        // right panel absorbs the rest.
        let (default, min, max) = right_panel_widths(1500.0);
        assert!((default - 736.0).abs() < 0.01);
        assert_eq!(min, RIGHT_PANEL_MIN_W);
        assert!((max - (1500.0 - CENTER_PANEL_MIN_W)).abs() < 0.01);

        // Default window: the right panel keeps its shared 480pt floor so the centre
        // does not collapse below a readable width.
        let (default, min, max) = right_panel_widths(1040.0);
        assert_eq!(default, RIGHT_PANEL_MIN_W);
        assert_eq!(min, RIGHT_PANEL_MIN_W);
        assert_eq!(max, 640.0);

        // Every tab uses the same floor, so activation cannot resize the panel.
        let (default, min, _) = right_panel_widths(1100.0);
        assert_eq!(default, RIGHT_PANEL_MIN_W);
        assert_eq!(min, RIGHT_PANEL_MIN_W);

        // Narrow rows keep both floors. The shell hides the right panel when
        // the row cannot hold the centre minimum and the panel minimum.
        let (default, min, max) = right_panel_widths(800.0);
        assert_eq!(default, RIGHT_PANEL_MIN_W);
        assert_eq!(min, RIGHT_PANEL_MIN_W);
        assert_eq!(max, RIGHT_PANEL_MIN_W);
    }

    #[test]
    fn squeezed_centre_restores_when_the_row_widens() {
        // 1040pt cannot hold the 764pt reading column beside the 480pt floor,
        // so the centre yields. The desired 764pt split comes back on a wide row.
        let narrow = right_panel_width_for_centre(1040.0, CENTER_PANEL_TARGET_W);
        assert_eq!(narrow, RIGHT_PANEL_MIN_W);
        assert!((1040.0 - narrow) < CENTER_PANEL_TARGET_W);

        let wide = right_panel_width_for_centre(1488.0, CENTER_PANEL_TARGET_W);
        assert!((wide - (1488.0 - CENTER_PANEL_TARGET_W)).abs() < 0.01);
        assert!(((1488.0 - wide) - CENTER_PANEL_TARGET_W).abs() < 0.01);

        // A dragged centre is restored the same way after a temporary clamp.
        // A 628pt centre yields on the narrow row and returns once the row is
        // wide enough, independently of which tab is active.
        let dragged = right_panel_width_for_centre(1040.0, 628.0);
        assert_eq!(dragged, RIGHT_PANEL_MIN_W);
        let restored = right_panel_width_for_centre(1488.0, 628.0);
        assert!((restored - (1488.0 - 628.0)).abs() < 0.01);
    }

    #[test]
    fn header_resume_only_targets_latest_root_turn() {
        let ctx = Context::default();
        let mut app = NativeApp::demo(&ctx);
        let turn = |id: &str, status: &str, nested: bool| TurnDto {
            id: id.to_owned(),
            session_id: "demo-1".to_owned(),
            status: status.to_owned(),
            nested,
            ..Default::default()
        };

        // An older failed turn must not keep offering resume after a newer
        // completed turn: the screenshot session shows 已完成 + 继续运行.
        app.turns = vec![
            turn("turn-failed", "failed", false),
            turn("turn-done", "completed", false),
        ];
        assert_eq!(
            app.latest_root_turn().map(|turn| turn.id.as_str()),
            Some("turn-done")
        );
        assert_eq!(app.resumable_turn_id(), None);

        // A trailing nested child must not mask the latest root turn.
        app.turns = vec![
            turn("turn-done", "completed", false),
            turn("turn-cancelled", "cancelled", false),
            turn("turn-child", "completed", true),
        ];
        assert_eq!(
            app.latest_root_turn().map(|turn| turn.id.as_str()),
            Some("turn-cancelled")
        );
        assert_eq!(app.resumable_turn_id().as_deref(), Some("turn-cancelled"));

        // Nested failures are not independently resumable.
        app.turns = vec![
            turn("turn-done", "completed", false),
            turn("turn-child", "failed", true),
        ];
        assert_eq!(
            app.latest_root_turn().map(|turn| turn.id.as_str()),
            Some("turn-done")
        );
        assert_eq!(app.resumable_turn_id(), None);
    }
}

#[test]
fn composer_footer_stays_within_composer_card() {
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;
    use std::cell::RefCell;
    use std::rc::Rc;

    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let app: Rc<RefCell<Option<NativeApp>>> = Rc::new(RefCell::new(None));
    let handle = app.clone();
    let ids: Rc<RefCell<Option<(egui::Id, egui::Id)>>> = Rc::new(RefCell::new(None));
    let id_cell = ids.clone();
    let mut harness = Harness::builder()
        .with_size([1600.0, 1000.0])
        .build_ui(move |ui| {
            let mut guard = handle.borrow_mut();
            let app = guard.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            *id_cell.borrow_mut() = Some((
                ui.make_persistent_id("native-sessions"),
                ui.make_persistent_id(ui.make_persistent_id(("native-right-panel", false))),
            ));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    harness.get_by_label("详情").click_accesskit();
    harness.run_steps(2);

    let card = app.borrow().as_ref().expect("app").composer_card_rect;
    // At 1600 wide the composer is clamped to 720 logical points, with
    // the card inset 16 on each side. The status strip must not widen it.
    assert!(
        card.width() <= 690.0,
        "composer card widened by overflowing child: {card:?}"
    );
    // The card sits centred in the centre column (rail edge .. right panel
    // edge), which keeps its 764pt reading target at this window size.
    let (rail_id, panel_id) = ids.borrow().expect("panel ids");
    let rail_right = egui::PanelState::load(&harness.ctx, rail_id)
        .expect("rail state")
        .outer_rect
        .right();
    let panel_left = egui::PanelState::load(&harness.ctx, panel_id)
        .expect("right panel state")
        .outer_rect
        .left();
    let centre_mid = (rail_right + panel_left) / 2.0;
    assert!(
        ((card.left() + card.right()) / 2.0 - centre_mid).abs() <= 2.0,
        "composer card shifted off-centre: {card:?} centre_mid={centre_mid}"
    );
    let context = harness
        .query_all_by_label_contains("16.0K / 1.0M")
        .last()
        .expect("context usage label")
        .rect();
    assert!(
        (context.right() - (card.right() - 19.0)).abs() <= 2.0,
        "context label not right-aligned inside card: label={context:?} card={card:?}"
    );
}

#[test]
fn window_resize_keeps_centre_reading_width() {
    use egui_kittest::Harness;
    use std::cell::RefCell;
    use std::rc::Rc;

    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let app: Rc<RefCell<Option<NativeApp>>> = Rc::new(RefCell::new(None));
    let handle = app.clone();
    let ids: Rc<RefCell<Option<(egui::Id, egui::Id)>>> = Rc::new(RefCell::new(None));
    let id_cell = ids.clone();
    let mut harness = Harness::builder()
        .with_size([1600.0, 1000.0])
        .build_ui(move |ui| {
            let mut guard = handle.borrow_mut();
            let app = guard.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            *id_cell.borrow_mut() = Some((
                ui.make_persistent_id(ui.make_persistent_id(("native-right-panel", false))),
                ui.make_persistent_id("native-sessions"),
            ));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    let (panel_id, rail_id) = ids.borrow().expect("panel ids");

    let panel_width = |harness: &Harness<'_>| {
        egui::PanelState::load(&harness.ctx, panel_id)
            .expect("right panel state")
            .outer_rect
            .width()
    };
    let rail_right = egui::PanelState::load(&harness.ctx, rail_id)
        .expect("rail state")
        .outer_rect
        .right();
    let panel_left = egui::PanelState::load(&harness.ctx, panel_id)
        .expect("right panel state")
        .outer_rect
        .left();
    let before = panel_width(&harness);
    let centre = panel_left - rail_right;
    assert!(
        (centre - CENTER_PANEL_TARGET_W).abs() < 2.0,
        "centre should start at the 764pt reading target: {centre}"
    );

    // Widen: the right panel absorbs the whole delta, the centre stays put.
    harness.set_size(egui::Vec2::new(1900.0, 1000.0));
    harness.run_steps(4);
    let grown = panel_width(&harness);
    assert!(
        (grown - before - 300.0).abs() < 2.0,
        "right panel must absorb the window delta: before={before} grown={grown}"
    );

    // Shrink back: the split restores instead of freezing the right panel.
    harness.set_size(egui::Vec2::new(1600.0, 1000.0));
    harness.run_steps(4);
    let restored = panel_width(&harness);
    assert!(
        (restored - before).abs() < 2.0,
        "shrinking back must restore the split: before={before} restored={restored}"
    );
}

#[test]
fn widening_from_a_narrow_window_restores_the_reading_column() {
    use egui_kittest::Harness;
    use std::cell::RefCell;
    use std::rc::Rc;

    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let app: Rc<RefCell<Option<NativeApp>>> = Rc::new(RefCell::new(None));
    let handle = app.clone();
    let ids: Rc<RefCell<Option<(egui::Id, egui::Id)>>> = Rc::new(RefCell::new(None));
    let id_cell = ids.clone();
    let mut harness = Harness::builder()
        .with_size([1280.0, 860.0])
        .build_ui(move |ui| {
            let mut guard = handle.borrow_mut();
            let app = guard.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            *id_cell.borrow_mut() = Some((
                ui.make_persistent_id(ui.make_persistent_id(("native-right-panel", false))),
                ui.make_persistent_id("native-sessions"),
            ));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    let (panel_id, rail_id) = ids.borrow().expect("panel ids");
    let centre = |harness: &Harness<'_>| {
        let rail_right = egui::PanelState::load(&harness.ctx, rail_id)
            .expect("rail state")
            .outer_rect
            .right();
        let panel_left = egui::PanelState::load(&harness.ctx, panel_id)
            .expect("right panel state")
            .outer_rect
            .left();
        panel_left - rail_right
    };
    let narrow = centre(&harness);
    assert!(
        narrow + 2.0 < CENTER_PANEL_TARGET_W,
        "1280pt window cannot keep the 764pt reading column: {narrow}"
    );
    assert!(
        narrow + 0.5 >= CENTER_PANEL_MIN_W,
        "centre must stay above its floor on the default window: {narrow}"
    );

    // A restored or manually widened window must give the centre its 764pt
    // reading target instead of freezing the squeezed first-frame split.
    harness.set_size(egui::Vec2::new(1728.0, 1084.0));
    harness.run_steps(4);
    let restored = centre(&harness);
    assert!(
        (restored - CENTER_PANEL_TARGET_W).abs() < 2.0,
        "widening must restore the 764pt reading column: {restored}"
    );
}

#[test]
fn dragged_right_width_persists_across_tabs() {
    use egui_kittest::Harness;
    use std::cell::RefCell;
    use std::rc::Rc;

    std::env::set_var("DQ_NATIVE_NO_PREFS", "1");
    let app: Rc<RefCell<Option<NativeApp>>> = Rc::new(RefCell::new(None));
    let handle = app.clone();
    let ids: Rc<RefCell<Option<(egui::Id, egui::Id)>>> = Rc::new(RefCell::new(None));
    let id_cell = ids.clone();
    let mut harness = Harness::builder()
        .with_size([1600.0, 1000.0])
        .build_ui(move |ui| {
            let mut guard = handle.borrow_mut();
            let app = guard.get_or_insert_with(|| NativeApp::demo(ui.ctx()));
            *id_cell.borrow_mut() = Some((
                ui.make_persistent_id("native-sessions"),
                ui.make_persistent_id(ui.make_persistent_id(("native-right-panel", false))),
            ));
            app.show_ui(ui);
        });
    harness.run_steps(6);
    let (rail_id, panel_id) = ids.borrow().expect("panel ids");
    let state = |harness: &Harness<'_>| {
        egui::PanelState::load(&harness.ctx, panel_id).expect("right panel state")
    };
    let before = state(&harness).outer_rect.width();
    let edge = state(&harness).outer_rect.left();
    assert!(
        egui::PanelState::load(&harness.ctx, rail_id).is_some(),
        "rail state"
    );

    // Drag the splitter 100pt left: the right panel grows, the centre yields.
    harness.drag_at(egui::pos2(edge, 500.0));
    harness.step();
    harness.hover_at(egui::pos2(edge - 100.0, 500.0));
    harness.step();
    harness.drop_at(egui::pos2(edge - 100.0, 500.0));
    harness.run_steps(3);
    let after = state(&harness).outer_rect.width();
    assert!(
        (after - before - 100.0).abs() < 3.0,
        "splitter drag must resize the panel: before={before} after={after}"
    );
    let rail_right = egui::PanelState::load(&harness.ctx, rail_id)
        .expect("rail state")
        .outer_rect
        .right();
    let centre = state(&harness).outer_rect.left() - rail_right;
    {
        let guard = app.borrow();
        let a = guard.as_ref().expect("app");
        let recorded = a.centre_width;
        assert!(
            recorded.is_some_and(|width| (width - centre).abs() < 3.0),
            "dragged centre must be recorded for persistence: {recorded:?} centre={centre}"
        );
        assert!(
            a.prefs_saved
                .centre_width
                .is_some_and(|width| (width - centre).abs() < 3.0),
            "dragged centre must reach the prefs snapshot"
        );
    }

    for tab in [TAB_FILES, TAB_PLAN, TAB_FILES] {
        app.borrow_mut().as_mut().expect("app").open_right_tab(tab);
        harness.run_steps(3);
        let switched = state(&harness).outer_rect.width();
        assert!(
            (switched - after).abs() < 0.5,
            "tab {tab} must reuse the dragged width: before={after} after={switched}"
        );
    }
}
#[cfg(test)]
mod usage_ui_tests {
    use super::*;

    #[test]
    fn usage_summary_and_cache_hit_helpers_match_contract() {
        assert_eq!(cache_hit_percent_for_counts(0, 0, 0), None);
        assert_eq!(cache_hit_percent_for_counts(1000, 0, 0), None);
        assert_eq!(cache_hit_percent_for_counts(1000, 900, 0), Some(90));
        assert_eq!(cache_hit_percent_for_counts(1000, 0, 200), Some(0));
        assert_eq!(cache_hit_percent_for_counts(1000, 1200, 0), Some(100));

        let events = vec![
            EventDto {
                seq: 1,
                kind: "llm.usage".to_owned(),
                turn_id: Some("turn-1".to_owned()),
                payload: serde_json::json!({
                    "promptTokens": 100,
                    "completionTokens": 20,
                    "totalTokens": 120,
                    "cacheReadTokens": 80,
                    "cacheCreationTokens": 10
                }),
                ..Default::default()
            },
            EventDto {
                seq: 2,
                kind: "llm.usage".to_owned(),
                turn_id: Some("turn-1".to_owned()),
                payload: serde_json::json!({
                    "promptTokens": 200,
                    "completionTokens": 30,
                    "totalTokens": 230,
                    "cacheReadTokens": 150
                }),
                ..Default::default()
            },
        ];
        let summary = usage_summary_from_events(&events);
        assert_eq!(summary.prompt_tokens, 300);
        assert_eq!(summary.completion_tokens, 50);
        assert_eq!(summary.total_tokens, 350);
        assert_eq!(summary.cache_read_tokens, 230);
        assert_eq!(summary.cache_creation_tokens, 10);
        assert_eq!(summary.call_count, 2);
        assert_eq!(summary.turn_count, 1);
        assert_eq!(summary.max_prompt_tokens, 200);
        assert_eq!(summary.avg_turn_tokens, 350);
        assert_eq!(cache_hit_percent(&summary), Some(77));
    }

    #[test]
    fn model_context_window_reads_config_and_falls_back() {
        let ctx = Context::default();
        let mut app = NativeApp::demo(&ctx);
        assert_eq!(app.model_context_window("claude-sonnet-4.6"), 1_000_000);
        assert_eq!(
            app.model_context_window("deepseek/deepseek-flash/high"),
            1_000_000
        );
        assert_eq!(app.model_context_window("missing/model"), 128_000);
    }
}

#[cfg(test)]
#[test]
fn common_providers_sort_before_long_tail() {
    assert!(provider_preference("deepseek") < provider_preference("openrouter"));
    assert!(provider_preference("openrouter") < provider_preference("above"));
}
