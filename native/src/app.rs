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
use danmo_ui::egui::{self, Align, Context, Layout, Margin, RichText, ScrollArea, Stroke};
use danmo_ui::markdown::MarkdownView;
use danmo_ui::prelude::*;
use danmo_ui::widgets::Spinner;
use danmo_ui::{Command, CommandRegistry};

use crate::api::{
    payload_text, ActivityDto, AgentDto, Api, AttachmentPayload, EventDto, FileChangeDto,
    FileContentDto, FileNodeDto, GitBranchesDto, GitChangesDto, GitCredentialsDto, GitDiffDto,
    GitRemotesDto, LLMConfigDto, MemoryDto, ModelDto, PendingDto, ProjectDto, SessionDto,
    SessionUsageDto, TableInfoDto, TableRowDto, TurnDto,
};
use crate::attach::Attachment;
use crate::modules::{self, Module, ModuleCtx, Remote};
use crate::plan::{self, PlanDoc};
use crate::terminal::Terminal;
use crate::trajectory::{self, RowKind, RowState};
use crate::widgets::{Composer, MessageBubble, MessageRole, ToolCard, ToolStatus};

const TAB_PLAN: usize = 0;
const TAB_FILES: usize = 1;
const TAB_MEMORY: usize = 2;
const TAB_TABLES: usize = 3;
const TAB_CHANGES: usize = 4;
const TAB_TERMINAL: usize = 5;
const TAB_TRAJECTORY: usize = 6;
const TAB_INSPECTOR: usize = 7;

enum FilePreview {
    Markdown(Box<MarkdownView>),
    Code(Box<CodeView>),
    Text(String),
    Binary,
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
    Checkout { branch: String },
    Commit { message: String },
}

enum FileUiAction {
    OpenDir(String),
    OpenFile(String),
    Up,
    Refresh,
    Back,
}

enum Loaded {
    Sessions {
        sessions: Vec<SessionDto>,
        projects: Vec<ProjectDto>,
        activity: Vec<ActivityDto>,
        agents: Vec<AgentDto>,
        models: Vec<ModelDto>,
    },
    Session {
        id: String,
        turns: Vec<TurnDto>,
        pending: Vec<PendingDto>,
    },
    Event {
        id: String,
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
        error: String,
    },
    FileReload {
        path: String,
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
        configs: Vec<LLMConfigDto>,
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
    },
    ApprovalDone {
        id: String,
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
    Error(String),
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
    app_cfg: Remote<serde_json::Value>,
    channels_cfg: Remote<serde_json::Value>,
    market_sources: Remote<serde_json::Value>,
    provider_form: (String, String, String, String),
    model_busy: HashSet<String>,
    traj_filter: String,
    traj_fold_tools: bool,
    traj_zoom: f32,
    traj_expanded: HashSet<i64>,
    sidebar_filter: String,
    session_view: usize,
    rail_collapsed: bool,
    module: Module,
    modules: modules::Modules,
    settings_tab: usize,
    settings_loading: bool,
    settings_error: Option<String>,
    llm_configs: Vec<LLMConfigDto>,
    session_usage: Remote<SessionUsageDto>,
    file_changes: Remote<Vec<FileChangeDto>>,
    turn_busy: bool,
    memories: Remote<Vec<MemoryDto>>,
    tables: Remote<Vec<TableInfoDto>>,
    table_rows: Remote<Vec<TableRowDto>>,
    table_selected: Option<TableInfoDto>,
    row_editor: Option<(TableInfoDto, String, String)>,
    row_delete: Option<(TableInfoDto, String)>,
    row_error: Option<String>,
    ai_diff: Option<(String, GitDiffDto)>,
    terminal: Terminal,
    terminal_demo_seeded: bool,
    prefs_saved: crate::prefs::Prefs,
    prefs_loaded: bool,
    attach_thumbs: HashMap<String, egui::TextureHandle>,
    summon_experts: HashSet<String>,
    tabs: Vec<String>,
    effort: String,
    plan_mode: bool,
    show_experts: bool,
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
    files: Vec<FileNodeDto>,
    files_path: String,
    files_loading: bool,
    files_error: Option<String>,
    file_selected: Option<String>,
    file_preview: Option<FilePreview>,
    file_raw: String,
    file_edit: Option<(String, String)>,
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
    diff_target: Option<(String, bool)>,
    project_open: bool,
    project_name: String,
    project_directory: String,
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
    preset: ThemePreset,
    inspector_open: bool,
    right_tab: usize,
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
    decided_approvals: HashSet<String>,
    answered_asks: HashSet<String>,
    answers: HashMap<String, String>,
    busy_actions: HashSet<String>,
}

enum UiAction {
    Drill {
        turn_id: String,
    },
    Undrill,
    Approval {
        id: String,
        approved: bool,
        scope: String,
    },
    Ask {
        id: String,
        answer: String,
    },
}

enum PendingUiAction {
    Delete { id: String },
    Steer { id: String },
    Clear,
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
            app_cfg: Remote::new(),
            channels_cfg: Remote::new(),
            market_sources: Remote::new(),
            provider_form: (
                "openai".to_owned(),
                String::new(),
                String::new(),
                String::new(),
            ),
            model_busy: HashSet::new(),
            traj_filter: String::new(),
            traj_fold_tools: false,
            traj_zoom: 1.0,
            traj_expanded: HashSet::new(),
            sidebar_filter: String::new(),
            session_view: 0,
            rail_collapsed: false,
            module: Module::Sessions,
            modules: modules::Modules::default(),
            settings_tab: 0,
            settings_loading: false,
            settings_error: None,
            llm_configs: Vec::new(),
            session_usage: Remote::new(),
            file_changes: Remote::new(),
            turn_busy: false,
            memories: Remote::new(),
            tables: Remote::new(),
            table_rows: Remote::new(),
            table_selected: None,
            row_editor: None,
            row_delete: None,
            row_error: None,
            ai_diff: None,
            terminal: Terminal::new(),
            terminal_demo_seeded: false,
            prefs_saved: crate::prefs::Prefs::default(),
            prefs_loaded: false,
            attach_thumbs: HashMap::new(),
            summon_experts: HashSet::new(),
            tabs: Vec::new(),
            effort: "off".to_owned(),
            plan_mode: false,
            show_experts: false,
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
            files: Vec::new(),
            files_path: String::new(),
            files_loading: false,
            files_error: None,
            file_selected: None,
            file_preview: None,
            file_raw: String::new(),
            file_edit: None,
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
            diff_target: None,
            project_open: false,
            project_name: String::new(),
            project_directory: String::new(),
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
            preset: ThemePreset::MacDark,
            inspector_open: false,
            right_tab: TAB_INSPECTOR,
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
            decided_approvals: HashSet::new(),
            answered_asks: HashSet::new(),
            answers: HashMap::new(),
            busy_actions: HashSet::new(),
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
                model_id: Some("deepseek/deepseek-flash".to_owned()),
                status: "idle".to_owned(),
                content: "UI 回归记录".to_owned(),
                updated_at: Some("2026-12-05T10:00:00Z".to_owned()),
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
        app.projects = vec![
            ProjectDto {
                id: "proj-demo".to_owned(),
                name: "danmo-work".to_owned(),
                directory: "/Users/nil.luo/Workspace/coding/danmo-work".to_owned(),
                created_at: None,
            },
            ProjectDto {
                id: "proj-novel".to_owned(),
                name: "Danmo Novel".to_owned(),
                directory: "/Users/nil.luo/Workspace/coding/danmo-novel".to_owned(),
                created_at: None,
            },
        ];
        app.agents = vec![
            AgentDto {
                id: "team".to_owned(),
                name: "Team Lead".to_owned(),
                description: "编排与实现".to_owned(),
                mode: "primary".to_owned(),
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
        app.models = vec![
            ModelDto {
                id: "claude-sonnet-4.6".to_owned(),
                name: "claude-sonnet-4.6".to_owned(),
            },
            ModelDto {
                id: "deepseek/deepseek-flash".to_owned(),
                name: "deepseek-flash".to_owned(),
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
                status: "completed".to_owned(),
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
            .register(Command::new("native.refresh", "刷新会话").category("连接"))
            .register(Command::new("native.inspector", "切换检查器").category("视图"))
            .register(Command::new("native.web", "打开 Web UI").category("视图"))
            .register(Command::new("theme.toggle", "切换深色 / 浅色主题").category("外观"))
            .register(Command::new("theme.mac-dark", "主题：Mac 深色").category("外观"))
            .register(Command::new("theme.mac-light", "主题：Mac 浅色").category("外观"))
            .register(Command::new("theme.nord", "主题：Nord").category("外观"))
            .register(Command::new("theme.tokyo", "主题：Tokyo Night").category("外观"))
            .register(Command::new("theme.minimal", "主题：Minimal 浅色").category("外观"))
            .register(Command::new("module.sessions", "模块：会话").category("模块"))
            .register(Command::new("module.workers", "模块：Workers").category("模块"))
            .register(Command::new("module.knowledge", "模块：知识库").category("模块"))
            .register(Command::new("module.skills", "模块：技能").category("模块"))
            .register(Command::new("module.plugins", "模块：插件").category("模块"))
            .register(Command::new("module.mcp", "模块：MCP").category("模块"))
            .register(Command::new("module.automations", "模块：自动化").category("模块"))
            .register(Command::new("module.usage", "模块：用量").category("模块"))
            .register(Command::new("module.settings", "模块：设置").category("模块"));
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

    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    pub fn inspector_open(&self) -> bool {
        self.inspector_open
    }

    pub fn event_count(&self) -> usize {
        self.events.len()
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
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
                Ok(sessions) => Loaded::Sessions {
                    sessions,
                    projects: api.projects().unwrap_or_default(),
                    activity: api.activity().unwrap_or_default(),
                    agents: api.agents().unwrap_or_default(),
                    models: api.models().unwrap_or_default(),
                },
                Err(error) => Loaded::Error(error),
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
            self.send_model = session.model_id.clone().unwrap_or_default();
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
        self.files_path.clear();
        self.files_error = None;
        self.file_selected = None;
        self.file_preview = None;
        self.changes = None;
        self.changes_loading = false;
        self.changes_error = None;
        self.diff = None;
        self.diff_target = None;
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
        self.stop_stream();
        if !self.network {
            return;
        }
        self.loading_session = true;
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match (api.turns(&id), api.pending(&id)) {
                (Ok(turns), Ok(pending)) => Loaded::Session { id, turns, pending },
                (Err(error), _) | (_, Err(error)) => Loaded::Error(error),
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
        self.start_stream();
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

    fn load_files(&mut self, path: String) {
        let Some(project_id) = self.current_project() else {
            self.files.clear();
            self.files_path.clear();
            self.files_error = Some("当前会话没有关联项目".to_owned());
            return;
        };
        self.files_path = path.clone();
        self.files_error = None;
        self.file_selected = None;
        self.file_preview = None;
        if !self.network {
            self.files = demo_files(&path);
            self.files_loading = false;
            return;
        }
        self.files_loading = true;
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
                Err(error) => Loaded::FilesFailed { error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn load_file(&mut self, path: String) {
        let Some(project_id) = self.current_project() else {
            return;
        };
        self.file_selected = Some(path.clone());
        self.file_preview = None;
        if !self.network {
            if let Some(content) = demo_file_content(&path) {
                self.file_preview = Some(file_preview(&content));
                self.file_raw = content.content.clone();
            }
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
                Err(error) => Loaded::FilesFailed { error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn load_changes(&mut self) {
        let Some(project_id) = self.current_project() else {
            self.changes = None;
            self.changes_error = Some("当前会话没有关联项目".to_owned());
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
        if !self.network {
            self.diff = Some(demo_diff(&path, staged));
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
                self.diff_target = None;
            }
            ChangesUiAction::Stage { path, staged } => {
                if !self.network {
                    if let Some(changes) = self.changes.as_mut() {
                        if let Some(change) = changes.changes.iter_mut().find(|c| c.file == path) {
                            change.staged = staged;
                        }
                    }
                    self.toasts.success(&self.ctx, "已更新暂存（演示数据）");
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
            ChangesUiAction::Checkout { branch } => {
                if !self.network {
                    if let Some(changes) = self.changes.as_mut() {
                        changes.branch = branch;
                    }
                    self.toasts.success(&self.ctx, "已切换分支（演示数据）");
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
                    self.toasts
                        .success(&self.ctx, format!("已提交（演示数据）：{message}"));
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
                                message: "已提交".to_owned(),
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
            FileUiAction::OpenDir(path) => self.load_files(path),
            FileUiAction::OpenFile(path) => self.load_file(path),
            FileUiAction::Refresh => {
                let path = self.files_path.clone();
                self.load_files(path);
            }
            FileUiAction::Up => {
                let mut path = self.files_path.clone();
                if let Some(index) = path.rfind('/') {
                    path.truncate(index);
                } else {
                    path.clear();
                }
                self.load_files(path);
            }
            FileUiAction::Back => {
                self.file_selected = None;
                self.file_preview = None;
            }
        }
    }

    fn queue_draft(&mut self) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let text = self.draft.trim().to_owned();
        if text.is_empty() || self.pending_busy.contains("enqueue") {
            return;
        }
        self.draft.clear();
        if !self.network {
            self.pending.push(PendingDto {
                id: format!("demo-pending-{}", self.pending.len() + 1),
                session_id: id,
                content: text,
                position: self.pending.len() as i64,
                status: "queued".to_owned(),
                ..Default::default()
            });
            self.toasts.success(&self.ctx, "已加入队列（演示数据）");
            return;
        }
        self.pending_busy.insert("enqueue".to_owned());
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api
                .enqueue_pending(&id, &text)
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
            PendingUiAction::Delete { id } | PendingUiAction::Steer { id } => {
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
                PendingUiAction::Clear => self.pending.clear(),
            }
            self.pending_busy.clear();
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = match action {
                PendingUiAction::Delete { id } => api
                    .delete_pending(&session_id, &id)
                    .and_then(|()| api.pending(&session_id)),
                PendingUiAction::Steer { id } => api.steer_pending(&session_id, &id),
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
            UiAction::Undrill => {
                self.drill_stack.pop();
            }
            UiAction::Approval {
                id,
                approved,
                scope,
            } => {
                if self.busy_actions.contains(&id) {
                    return;
                }
                if !self.network {
                    self.decided_approvals.insert(id);
                    self.toasts.success(&self.ctx, "审批已提交（演示数据）");
                    return;
                }
                self.busy_actions.insert(id.clone());
                let api = self.api.clone();
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let message = match api.decide_approval(&id, approved, &scope) {
                        Ok(()) => Loaded::ApprovalDone { id },
                        Err(error) => Loaded::ActionFailed { id, error },
                    };
                    let _ = tx.send(message);
                    ctx.request_repaint();
                });
            }
            UiAction::Ask { id, answer } => {
                if self.busy_actions.contains(&id) {
                    return;
                }
                if !self.network {
                    self.answered_asks.insert(id.clone());
                    self.answers.insert(id, answer);
                    self.toasts.success(&self.ctx, "回答已提交（演示数据）");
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
                .filter(|model| self.models.iter().any(|item| &item.id == model));
            self.compose_model = recent
                .or_else(|| self.models.first().map(|model| model.id.clone()))
                .unwrap_or_default();
        }
    }

    fn new_session(&mut self, project_id: Option<String>) {
        self.ensure_compose_defaults();
        self.compose_open = true;
        self.compose_project = project_id.clone();
        self.compose_busy = false;
        self.sending = false;
        self.error = None;
        self.draft.clear();
        if let Some(project_id) = project_id {
            self.expanded_projects.insert(project_id);
        }
    }

    fn cancel_compose(&mut self) {
        self.compose_open = false;
        self.compose_project = None;
        self.compose_busy = false;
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
            self.toasts.success(&self.ctx, "会话已创建（演示数据）");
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
        if text.trim().is_empty() || self.sending {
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
            self.toasts.success(&self.ctx, "已发送（演示数据）");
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
                    self.projects = projects;
                    self.activity = activity
                        .into_iter()
                        .map(|item| (item.session_id.clone(), item))
                        .collect();
                    if !agents.is_empty() {
                        self.agents = agents;
                    }
                    if !models.is_empty() {
                        self.models = models;
                    }
                    self.ensure_compose_defaults();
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
                Loaded::Created { session } => {
                    self.sending = false;
                    self.compose_busy = false;
                    self.compose_open = false;
                    self.compose_project = None;
                    let id = session.id.clone();
                    if !self
                        .sessions
                        .iter()
                        .any(|existing| existing.id == session.id)
                    {
                        self.sessions.insert(0, session);
                    }
                    self.toasts.success(&self.ctx, "会话已创建");
                    self.select_session(id);
                    self.start_stream();
                    self.refresh_sessions();
                }
                Loaded::ProjectCreated { project } => {
                    self.project_busy = false;
                    self.project_open = false;
                    self.expanded_projects.insert(project.id.clone());
                    self.toasts
                        .success(&self.ctx, format!("已创建项目「{}」", project.name));
                    self.refresh_sessions();
                }
                Loaded::Settings { configs } => {
                    self.settings_loading = false;
                    self.model_busy.clear();
                    self.llm_configs = configs;
                    self.settings_error = None;
                }
                Loaded::SettingsFailed { error } => {
                    self.settings_loading = false;
                    self.settings_error = Some(error);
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
                Loaded::Session { id, turns, pending } => {
                    if self.selected.as_deref() == Some(id.as_str()) {
                        self.turns = turns;
                        self.pending = pending;
                        self.loading_session = false;
                    }
                }
                Loaded::Event { id, event } => {
                    if event.kind == "permission.decided" {
                        if let Some(approval_id) = event
                            .payload
                            .get("approvalId")
                            .and_then(serde_json::Value::as_str)
                        {
                            self.decided_approvals.insert(approval_id.to_owned());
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
                Loaded::StreamEnded { id } => {
                    if self.selected.as_deref() == Some(id.as_str()) {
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
                } => {
                    if self.current_project().as_deref() == Some(project_id.as_str()) {
                        self.files = nodes;
                        self.files_path = path;
                        self.files_loading = false;
                        self.files_error = None;
                    }
                }
                Loaded::FileContent {
                    project_id,
                    path,
                    content,
                } => {
                    if self.current_project().as_deref() == Some(project_id.as_str())
                        && self.file_selected.as_deref() == Some(path.as_str())
                    {
                        self.file_preview = Some(file_preview(&content));
                        self.files_loading = false;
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
                    self.load_file(path);
                }
                Loaded::FilesFailed { error } => {
                    self.files_loading = false;
                    self.files_error = Some(error);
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
                        self.diff = Some(diff);
                    }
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
                Loaded::ApprovalDone { id } => {
                    self.busy_actions.remove(&id);
                    self.decided_approvals.insert(id);
                    self.toasts.success(&self.ctx, "审批已提交");
                }
                Loaded::AskDone { id, answer } => {
                    self.busy_actions.remove(&id);
                    self.answered_asks.insert(id.clone());
                    self.answers.insert(id, answer);
                    self.toasts.success(&self.ctx, "回答已提交");
                }
                Loaded::ActionFailed { id, error } => {
                    self.busy_actions.remove(&id);
                    self.toasts.danger(&self.ctx, error);
                }
                Loaded::Sent => {
                    self.sending = false;
                    self.attachments.clear();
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

    fn archive_session(&mut self, id: String) {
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
            self.toasts.success(&self.ctx, "会话已归档（演示数据）");
            return;
        }
        self.sidebar_busy.insert(id.clone());
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.archive_session(&id) {
                Ok(()) => Loaded::SidebarChanged {
                    message: "会话已归档".to_owned(),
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
            self.toasts.success(&self.ctx, "会话已删除（演示数据）");
            return;
        }
        self.sidebar_busy.insert(id.clone());
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.delete_session(&id) {
                Ok(()) => Loaded::SidebarChanged {
                    message: "会话已删除".to_owned(),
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
            self.toasts.success(&self.ctx, "项目已重命名（演示数据）");
            return;
        }
        self.sidebar_busy.insert(id.clone());
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.rename_project(&id, &name) {
                Ok(()) => Loaded::SidebarChanged {
                    message: "项目已重命名".to_owned(),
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
            self.toasts.success(&self.ctx, "项目已删除（演示数据）");
            return;
        }
        self.sidebar_busy.insert(id.clone());
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.delete_project(&id) {
                Ok(()) => Loaded::SidebarChanged {
                    message: "项目已删除".to_owned(),
                },
                Err(error) => Loaded::SidebarFailed { id, error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn effective_model(&self) -> String {
        let base = self
            .send_model
            .rsplit_once('/')
            .map(|(head, tail)| {
                if matches!(tail, "off" | "low" | "medium" | "high" | "xhigh") {
                    head.to_owned()
                } else {
                    self.send_model.clone()
                }
            })
            .unwrap_or_else(|| self.send_model.clone());
        if self.effort == "off" || base.is_empty() {
            base
        } else {
            format!("{base}/{}", self.effort)
        }
    }

    fn summon_prefix(&self) -> String {
        if self.summon_experts.is_empty() {
            return String::new();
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
                    self.attach_error = Some(format!("「{}」已经添加", attachment.name));
                    return;
                }
                self.toasts
                    .success(&self.ctx, format!("已添加 {}", attachment.name));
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
            self.llm_configs = demo_llm_configs();
            self.settings_loading = false;
            return;
        }
        self.settings_loading = true;
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.llm_configs() {
                Ok(configs) => Loaded::Settings { configs },
                Err(error) => Loaded::SettingsFailed { error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn create_project(&mut self) {
        let name = self.project_name.trim().to_owned();
        if name.is_empty() || self.project_busy {
            return;
        }
        let directory = self.project_directory.trim().to_owned();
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
                created_at: None,
            };
            self.projects.push(project.clone());
            self.project_busy = false;
            self.project_open = false;
            self.expanded_projects.insert(project.id.clone());
            self.toasts.success(&self.ctx, "已创建项目（演示数据）");
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.create_project(&name, &directory) {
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
            danmo_ui::widgets::Dialog::new("native-session-rename", "重命名会话")
                .width(380.0)
                .show(ctx, &mut open, |ui| {
                    TextInput::new(name).label(t!("名称")).show(ui);
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if Button::new(t!("取消")).show(ui).clicked() {
                            cancel = true;
                        }
                        if Button::primary(t!("保存"))
                            .enabled(!name.trim().is_empty())
                            .show(ui)
                            .clicked()
                        {
                            save = true;
                        }
                    });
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
                                message: "已重命名".to_owned(),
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
                    self.toasts.success(&self.ctx, "已重命名（演示数据）");
                }
            }
        }
        if self.attach_open {
            let mut open = self.attach_open;
            let mut add = false;
            let mut cancel = false;
            danmo_ui::widgets::Dialog::new("native-add-attachment", "添加图片附件")
                .width(460.0)
                .show(ctx, &mut open, |ui| {
                    ui.horizontal(|ui| {
                        TextInput::new(&mut self.attach_path)
                            .label("图片路径")
                            .hint("/Users/me/Pictures/screenshot.png")
                            .show(ui);
                        if Button::new(t!("选择文件…"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            if let Some(file) = rfd::FileDialog::new()
                                .add_filter("images", &["png", "jpg", "jpeg", "webp", "gif"])
                                .pick_file()
                            {
                                self.attach_path = file.to_string_lossy().to_string();
                            }
                        }
                    });
                    if let Some(error) = &self.attach_error {
                        ui.add_space(6.0);
                        Notice::danger(t!("无法添加附件"))
                            .body(error.as_str())
                            .show(ui);
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("支持 png / jpg / webp / gif；也可以直接把图片拖进窗口。")
                            .size(11.0)
                            .color(ctx.danmo_theme().palette.label_tertiary),
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if Button::new(t!("取消")).show(ui).clicked() {
                            cancel = true;
                        }
                        if Button::primary("添加")
                            .enabled(!self.attach_path.trim().is_empty())
                            .show(ui)
                            .clicked()
                        {
                            add = true;
                        }
                    });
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
            danmo_ui::widgets::Dialog::new("native-new-project", "新建项目")
                .width(420.0)
                .show(ctx, &mut open, |ui| {
                    TextInput::new(&mut self.project_name)
                        .label("项目名称")
                        .hint("例如 danmo-work")
                        .show(ui);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        TextInput::new(&mut self.project_directory)
                            .label("项目目录")
                            .hint("留空则使用应用数据目录")
                            .show(ui);
                        if Button::new(t!("浏览…"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                self.project_directory = dir.to_string_lossy().to_string();
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("目录必须可读写；留空时由后端创建默认目录。")
                            .size(11.0)
                            .color(ctx.danmo_theme().palette.label_tertiary),
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if Button::new(t!("取消")).show(ui).clicked() {
                            cancel = true;
                        }
                        let response = Button::primary(t!("创建"))
                            .enabled(!self.project_name.trim().is_empty() && !self.project_busy)
                            .show(ui);
                        if response.clicked() {
                            create = true;
                        }
                        if self.project_busy {
                            Spinner::new().show(ui);
                        }
                    });
                });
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
            danmo_ui::widgets::Dialog::new("native-rename-project", "重命名项目")
                .width(360.0)
                .show(ctx, &mut open, |ui| {
                    TextInput::new(&mut self.rename_name)
                        .label("项目名称")
                        .show(ui);
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if Button::new(t!("取消")).show(ui).clicked() {
                            cancel = true;
                        }
                        if Button::primary(t!("保存"))
                            .enabled(!self.rename_name.trim().is_empty())
                            .show(ui)
                            .clicked()
                        {
                            save = true;
                        }
                    });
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
                    "删除项目",
                    format!("删除项目「{name}」及其会话？此操作不可恢复。"),
                ),
                Some(DeleteTarget::Session { title, .. }) => {
                    ("删除会话", format!("删除会话「{title}」？此操作不可恢复。"))
                }
                None => ("删除", String::new()),
            };
            let mut open = self.delete_open;
            let confirmed = danmo_ui::widgets::confirm(
                ctx,
                "native-delete-target",
                &mut open,
                title,
                message.as_str(),
                "删除",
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

    pub fn show_ui(&mut self, root: &mut egui::Ui) {
        let ctx = root.ctx().clone();
        if !self.prefs_loaded {
            self.prefs_loaded = true;
            let prefs = crate::prefs::load();
            self.rail_collapsed = prefs.rail_collapsed;
            self.right_tab = prefs.right_tab;
            self.inspector_open = prefs.drawer_open;
            self.session_view = prefs.session_view;
            self.traj_fold_tools = prefs.fold_tools;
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
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::B)) {
            self.rail_collapsed = !self.rail_collapsed;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::N)) {
            self.new_session(None);
            self.open_module(Module::Sessions);
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma)) {
            self.open_module(Module::Settings);
        }
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) && self.inspector_open {
            self.inspector_open = false;
        }

        let theme = Theme::preset(self.preset);
        let palette = theme.palette;

        let mut new_session_request: Option<Option<String>> = None;
        let mut new_project_request = false;
        let rail_width = if self.rail_collapsed { 44.0 } else { 280.0 };
        let mut pending_action: Option<PendingUiAction> = None;
        let mut plan_prefill: Option<String> = None;
        let mut file_action: Option<FileUiAction> = None;
        let mut changes_action: Option<ChangesUiAction> = None;
        egui::Panel::left("native-sessions")
            .exact_size(rail_width)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(palette.bg_base)
                    .stroke(Stroke::new(1.0, palette.border_subtle))
                    .inner_margin(Margin::symmetric(
                        if self.rail_collapsed { 6 } else { 10 },
                        12,
                    )),
            )
            .show(root, |ui| {
                if self.rail_collapsed {
                    let mut expand = false;
                    let mut new_session = false;
                    let mut module_request: Option<Module> = None;
                    let mut open_settings = false;
                    ui.vertical_centered(|ui| {
                        if IconButton::new(Icon::Plus, "新建会话").show(ui).clicked() {
                            new_session = true;
                        }
                        ui.add_space(4.0);
                        if IconButton::new(Icon::Sidebar, t!("展开侧栏"))
                            .show(ui)
                            .clicked()
                        {
                            expand = true;
                        }
                    });
                    ui.add_space(12.0);
                    ui.vertical_centered(|ui| {
                        MenuButton::new(t!("模块"))
                            .icon(Icon::Grid)
                            .width(180.0)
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
                        ui.add_space(4.0);
                        if IconButton::new(Icon::Sliders, t!("设置"))
                            .show(ui)
                            .clicked()
                        {
                            open_settings = true;
                        }
                    });
                    if expand {
                        self.rail_collapsed = false;
                    }
                    if new_session {
                        self.new_session(None);
                        self.open_module(Module::Sessions);
                    }
                    if open_settings {
                        self.open_module(Module::Settings);
                    }
                    if let Some(module) = module_request {
                        self.open_module(module);
                    }
                    return;
                }
                let mut new_session_click = false;
                let mut new_project_click = false;
                let mut collapse_rail = false;
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 36.0).max(80.0);
                    ui.allocate_ui_with_layout(
                        egui::Vec2::new(width, 30.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            if Button::new(t!("新会话"))
                                .icon(Icon::Plus)
                                .full_width()
                                .show(ui)
                                .clicked()
                            {
                                new_session_click = true;
                            }
                        },
                    );
                    if IconButton::new(Icon::Sidebar, t!("收起侧栏"))
                        .show(ui)
                        .clicked()
                    {
                        collapse_rail = true;
                    }
                });
                if new_session_click {
                    new_session_request = Some(None);
                }
                if collapse_rail {
                    self.rail_collapsed = true;
                }
                ui.add_space(6.0);
                TextInput::new(&mut self.sidebar_filter)
                    .hint(t!("搜索会话或项目"))
                    .icon(Icon::Search)
                    .accessible_name("搜索会话或项目")
                    .show(ui);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let mut mode = self.session_view;
                    let options = [(0usize, t!("列表")), (1usize, t!("看板"))];
                    if Segmented::new("native-session-view", &mut mode, &options)
                        .show(ui)
                        .changed()
                    {
                        self.session_view = mode;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if IconButton::new(Icon::Plus, t!("新建项目"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            new_project_click = true;
                        }
                    });
                });
                if new_project_click {
                    new_project_request = true;
                }
                ui.add_space(6.0);

                let list_height = (ui.available_height() - 46.0).max(120.0);
                ScrollArea::vertical()
                    .id_salt("native-session-list")
                    .auto_shrink([false, false])
                    .max_height(list_height)
                    .show(ui, |ui| {
                        if self.loading_sessions && self.sessions.is_empty() {
                            for _ in 0..5 {
                                Skeleton::text().show(ui);
                                ui.add_space(8.0);
                            }
                        } else if self.sessions.is_empty() {
                            Notice::warning(t!("还没有会话"))
                                .body(t!("启动后端后点击刷新，或先在 Web UI 创建会话。"))
                                .show(ui);
                            if Button::primary("刷新").show(ui).clicked() {
                                self.refresh_sessions();
                            }
                        } else if self.session_view == 1 {
                            self.session_board(ui);
                        } else {
                            let filter = self.sidebar_filter.trim().to_lowercase();
                            let mut groups = session_groups(&self.sessions, &self.projects);
                            if !filter.is_empty() {
                                groups.retain_mut(|group| {
                                    if group.name.to_lowercase().contains(&filter) {
                                        return true;
                                    }
                                    group.sessions.retain(|session| {
                                        let title = Self::session_title(session).to_lowercase();
                                        title.contains(&filter)
                                            || session.content.to_lowercase().contains(&filter)
                                    });
                                    !group.sessions.is_empty()
                                });
                            }
                            let mut clicked_session = None;
                            let mut toggle_project = None;
                            let mut toggle_more = None;
                            let mut rename_request: Option<(String, String)> = None;
                            let mut delete_project_request: Option<(String, String)> = None;
                            let mut archive_request: Option<String> = None;
                            let mut session_rename_request: Option<(String, String)> = None;
                            let mut delete_session_request: Option<(String, String)> = None;
                            for group in &groups {
                                let expanded = self.expanded_projects.contains(&group.id);
                                let (rect, response) = ui.allocate_exact_size(
                                    egui::Vec2::new(ui.available_width(), 26.0),
                                    egui::Sense::click(),
                                );
                                if response.hovered() {
                                    ui.painter().rect_filled(
                                        rect,
                                        egui::CornerRadius::same(theme.radius.button),
                                        palette.surface_inset_hover,
                                    );
                                }
                                Icon::Folder.paint(
                                    ui.painter(),
                                    egui::Rect::from_center_size(
                                        egui::Pos2::new(rect.left() + 12.0, rect.center().y),
                                        egui::Vec2::splat(13.0),
                                    ),
                                    palette.label_tertiary,
                                );
                                let name = ui.painter().layout_no_wrap(
                                    group.name.clone(),
                                    theme.font_id(TextRole::Nav),
                                    palette.label_secondary,
                                );
                                ui.painter().galley(
                                    egui::Pos2::new(
                                        rect.left() + 24.0,
                                        rect.center().y - name.size().y / 2.0,
                                    ),
                                    name,
                                    palette.label_secondary,
                                );
                                let icon = if expanded {
                                    Icon::ChevronDown
                                } else {
                                    Icon::ChevronRight
                                };
                                icon.paint(
                                    ui.painter(),
                                    egui::Rect::from_center_size(
                                        egui::Pos2::new(rect.right() - 8.0, rect.center().y),
                                        egui::Vec2::splat(12.0),
                                    ),
                                    palette.label_quaternary,
                                );
                                response.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::Role::Button,
                                        true,
                                        expanded,
                                        group.name.clone(),
                                    )
                                });
                                if response.clicked() {
                                    toggle_project = Some(group.id.clone());
                                }
                                let project_id = group.id.clone();
                                let project_name = group.name.clone();
                                response.context_menu(|ui| {
                                    if menu_item(ui, "新建会话", Some(Icon::Plus), None, true)
                                        .clicked()
                                    {
                                        new_session_request = Some(if group.id == "__none__" {
                                            None
                                        } else {
                                            Some(group.id.clone())
                                        });
                                    }
                                    if menu_item(ui, "重命名项目", None, None, true).clicked()
                                    {
                                        rename_request =
                                            Some((project_id.clone(), project_name.clone()));
                                    }
                                    if menu_item(ui, "删除项目", Some(Icon::Trash), None, true)
                                        .clicked()
                                    {
                                        delete_project_request =
                                            Some((project_id.clone(), project_name.clone()));
                                    }
                                });
                                if expanded {
                                    ui.indent(("native-project", group.id.as_str()), |ui| {
                                        let show_all = self.expanded_sessions.contains(&group.id);
                                        let limit = if show_all {
                                            group.sessions.len()
                                        } else {
                                            group.sessions.len().min(4)
                                        };
                                        for session in &group.sessions[..limit] {
                                            let selected = self.selected.as_deref()
                                                == Some(session.id.as_str());
                                            let time = relative_time(session.updated_at.as_deref());
                                            let (tone, _label) =
                                                session_state(session, &self.activity);
                                            let row = ListRow::new(Self::session_title(session))
                                                .dot(tone)
                                                .trailing(time.as_str())
                                                .selected(selected);
                                            let response = row.show(ui);
                                            if response.clicked() {
                                                clicked_session = Some(session.id.clone());
                                            }
                                            let session_id = session.id.clone();
                                            let session_title =
                                                Self::session_title(session).to_owned();
                                            response.context_menu(|ui| {
                                                if menu_item(ui, "重命名会话", None, None, true)
                                                    .clicked()
                                                {
                                                    session_rename_request = Some((
                                                        session_id.clone(),
                                                        session_title.clone(),
                                                    ));
                                                }
                                                if menu_item(ui, "归档会话", None, None, true)
                                                    .clicked()
                                                {
                                                    archive_request = Some(session_id.clone());
                                                }
                                                if menu_item(
                                                    ui,
                                                    "删除会话",
                                                    Some(Icon::Trash),
                                                    None,
                                                    true,
                                                )
                                                .clicked()
                                                {
                                                    delete_session_request = Some((
                                                        session_id.clone(),
                                                        session_title.clone(),
                                                    ));
                                                }
                                            });
                                        }
                                        if group.sessions.len() > 4 {
                                            let label = if show_all {
                                                "收起".to_owned()
                                            } else {
                                                format!("显示更多（{}）", group.sessions.len() - 4)
                                            };
                                            if Button::new(label.as_str())
                                                .variant(ButtonVariant::Ghost)
                                                .size(ControlSize::Small)
                                                .show(ui)
                                                .clicked()
                                            {
                                                toggle_more = Some(group.id.clone());
                                            }
                                        }
                                        if group.sessions.is_empty() {
                                            ui.label(
                                                RichText::new("暂无会话")
                                                    .size(11.0)
                                                    .color(palette.label_quaternary),
                                            );
                                        }
                                    });
                                }
                                ui.add_space(3.0);
                            }
                            drop(groups);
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
                            if let Some(project) = new_session_request.take() {
                                self.new_session(project);
                            }
                            if let Some((id, name)) = rename_request {
                                self.rename_target = Some(id);
                                self.rename_name = name;
                                self.rename_open = true;
                            }
                            if let Some((id, name)) = delete_project_request {
                                self.delete_target = Some(DeleteTarget::Project { id, name });
                                self.delete_open = true;
                            }
                            if let Some((id, title)) = session_rename_request {
                                self.session_rename = Some((id, title));
                            }
                            if let Some(id) = archive_request {
                                self.archive_session(id);
                            }
                            if let Some((id, title)) = delete_session_request {
                                self.delete_target = Some(DeleteTarget::Session { id, title });
                                self.delete_open = true;
                            }
                            if let Some(id) = clicked_session {
                                self.select_session(id);
                                self.open_module(Module::Sessions);
                            }
                        }
                    });
                ui.add_space(8.0);
                let mut module_request: Option<Module> = None;
                let mut open_settings = false;
                let mut open_palette = false;
                let mut refresh = false;
                ui.horizontal(|ui| {
                    egui::Frame::new()
                        .fill(palette.fill_muted)
                        .corner_radius(egui::CornerRadius::same(12))
                        .inner_margin(Margin::symmetric(6, 3))
                        .show(ui, |ui| {
                            ui.label(RichText::new("N").size(11.0).color(palette.label_secondary));
                        });
                    Badge::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                        .bordered(false)
                        .show(ui);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if IconButton::new(Icon::Sliders, t!("设置"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            open_settings = true;
                        }
                        MenuButton::new(t!("模块"))
                            .icon(Icon::Grid)
                            .width(180.0)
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
                        if IconButton::new(Icon::Command, t!("命令面板"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            open_palette = true;
                        }
                        if IconButton::new(Icon::Refresh, t!("刷新会话"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            refresh = true;
                        }
                    });
                });
                if open_settings {
                    self.open_module(Module::Settings);
                }
                if let Some(module) = module_request {
                    self.open_module(module);
                }
                if open_palette {
                    self.palette.open();
                }
                if refresh {
                    self.refresh_sessions();
                }
            });

        if self.inspector_open && self.module == Module::Sessions {
            self.load_session_extras();
            let drawer_width = match self.right_tab {
                TAB_TRAJECTORY => 900.0,
                TAB_CHANGES => 520.0,
                _ => 380.0,
            };
            let mut drawer_open = self.inspector_open;
            danmo_ui::widgets::Drawer::new("native-right-drawer", &mut drawer_open)
                .width(drawer_width)
                .title(right_tab_label(self.right_tab))
                .scrim(false)
                .show(&ctx, |ui| {
                    let plan_doc = plan::from_events(&self.events);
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
                    } else {
                    let session = self.current().cloned();
                    Inspector::new("会话检查器")
                        .subtitle(
                            session
                                .as_ref()
                                .map(Self::session_title)
                                .unwrap_or("未选择"),
                        )
                        .show(ui, |ui| {
                            inspector_section(ui, "meta", t!("元数据"), |ui| {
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
                                    inspector_kv(ui, t!("状态"), status_label(&session.status));
                                    inspector_kv(
                                        ui,
                                        "项目",
                                        &session
                                            .project_id
                                            .as_deref()
                                            .map(|id| self.project_label(id))
                                            .unwrap_or_else(|| "—".to_owned()),
                                    );
                                } else {
                                    inspector_empty(ui, "选择一个会话查看详情。");
                                }
                            });
                            inspector_section(ui, "conn", t!("连接"), |ui| {
                                inspector_kv(ui, t!("后端"), self.api.base());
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
                            inspector_section(ui, "usage", "用量", |ui| {
                                match self.session_usage.value() {
                                    Some(usage) => {
                                        inspector_kv(
                                            ui,
                                            "总 Tokens",
                                            &crate::modules::format_compact(
                                                usage.summary.total_tokens,
                                            ),
                                        );
                                        inspector_kv(
                                            ui,
                                            "输入 / 输出",
                                            &format!(
                                                "{} / {}",
                                                crate::modules::format_compact(
                                                    usage.summary.prompt_tokens
                                                ),
                                                crate::modules::format_compact(
                                                    usage.summary.completion_tokens
                                                )
                                            ),
                                        );
                                        inspector_kv(
                                            ui,
                                            "调用 / 轮次",
                                            &format!(
                                                "{} / {}",
                                                usage.summary.call_count, usage.summary.turn_count
                                            ),
                                        );
                                    }
                                    None => {
                                        inspector_empty(ui, "暂无用量统计。");
                                    }
                                }
                                let session = self.current().cloned();
                                if let Some(session) = session {
                                    ui.horizontal(|ui| {
                                        if let Some(model) = session.model_id.clone() {
                                            if Button::new("模型下钻")
                                                .size(ControlSize::Small)
                                                .show(ui)
                                                .clicked()
                                            {
                                                self.modules.usage.preset_drill("model", &model);
                                                self.open_module(Module::Usage);
                                            }
                                        }
                                        if let Some(agent) = session.agent_id.clone() {
                                            if Button::new("Agent 下钻")
                                                .size(ControlSize::Small)
                                                .show(ui)
                                                .clicked()
                                            {
                                                self.modules.usage.preset_drill("agent", &agent);
                                                self.open_module(Module::Usage);
                                            }
                                        }
                                    });
                                }
                            });
                            inspector_section(ui, "file-changes", t!("文件变更"), |ui| {
                                let changes = self.file_changes.value().cloned().unwrap_or_default();
                                if changes.is_empty() {
                                    inspector_empty(ui, "本会话还没有文件写入。");
                                }
                                for change in changes.iter().take(12) {
                                    ui.horizontal(|ui| {
                                        Badge::new(change.op.as_str())
                                            .tone(match change.op.as_str() {
                                                "create" => Tone::Success,
                                                "delete" => Tone::Danger,
                                                _ => Tone::Warning,
                                            })
                                            .bordered(false)
                                            .show(ui);
                                        ui.label(
                                            RichText::new(truncate(change.path.as_str(), 40))
                                                .size(11.0)
                                                .color(theme.palette.label_secondary),
                                        );
                                    });
                                }
                            });
                            inspector_section(ui, "ai-review", t!("AI 审查"), |ui| {
                                let changes = self.file_changes.value().cloned().unwrap_or_default();
                                if changes.is_empty() {
                                    inspector_empty(ui, "本会话还没有文件写入可供审查。");
                                }
                                for change in changes.iter().take(8) {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(truncate(change.path.as_str(), 26))
                                                .size(11.0)
                                                .color(theme.palette.label_secondary),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if Button::new("接受")
                                                    .size(ControlSize::Small)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    self.ai_apply(
                                                        change.turn_id.clone(),
                                                        change.path.clone(),
                                                    );
                                                }
                                                if Button::new("还原")
                                                    .size(ControlSize::Small)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    self.ai_revert(
                                                        change.turn_id.clone(),
                                                        change.path.clone(),
                                                    );
                                                }
                                                if Button::new("diff")
                                                    .size(ControlSize::Small)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    self.ai_show_diff(
                                                        change.turn_id.clone(),
                                                        change.path.clone(),
                                                    );
                                                }
                                            },
                                        );
                                    });
                                }
                            });
                            inspector_section(ui, "pending", t!("待发送队列"), |ui| {
                                ui.horizontal(|ui| {
                                    Badge::new(self.pending.len().to_string()).show(ui);
                                    if !self.pending.is_empty()
                                        && Button::danger("清空")
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                    {
                                        pending_action = Some(PendingUiAction::Clear);
                                    }
                                });
                                if self.pending.is_empty() {
                                    inspector_empty(ui, "队列为空；Composer 可「加入队列」。");
                                }
                                for item in &self.pending {
                                    let busy = self.pending_busy.contains(&item.id);
                                    egui::Frame::new()
                                        .fill(theme.palette.surface_inset)
                                        .corner_radius(egui::CornerRadius::same(
                                            theme.radius.button,
                                        ))
                                        .inner_margin(Margin::symmetric(8, 6))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.label(
                                                RichText::new(item.content.as_str())
                                                    .size(12.0)
                                                    .color(theme.palette.label_secondary),
                                            );
                                            ui.horizontal_wrapped(|ui| {
                                                Badge::new(item.status.as_str()).show(ui);
                                                if item.status == "queued"
                                                    && Button::new("插队")
                                                        .size(ControlSize::Small)
                                                        .enabled(!busy)
                                                        .show(ui)
                                                        .clicked()
                                                {
                                                    pending_action = Some(PendingUiAction::Steer {
                                                        id: item.id.clone(),
                                                    });
                                                }
                                                if Button::new(t!("删除"))
                                                    .size(ControlSize::Small)
                                                    .enabled(!busy)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    pending_action = Some(PendingUiAction::Delete {
                                                        id: item.id.clone(),
                                                    });
                                                }
                                                if busy {
                                                    Spinner::new().show(ui);
                                                }
                                            });
                                        });
                                }
                            });
                        });
                    }
                });
            self.inspector_open = drawer_open;
        }
        if let Some(text) = plan_prefill {
            self.draft = text;
            self.toasts.success(&self.ctx, "计划已填入输入框");
        }
        if let Some(action) = file_action {
            self.handle_file_action(action);
        }
        if let Some(action) = changes_action {
            self.handle_changes_action(action);
        }
        if let Some(action) = pending_action {
            self.mutate_pending(action);
        }

        if self.module == Module::Sessions {
            egui::Panel::top("native-session-tabs")
                .exact_size(44.0)
                .frame(egui::Frame::new().fill(palette.bg_page))
                .show(root, |ui| {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        let tabs = self.tabs.clone();
                        let mut close_tab: Option<String> = None;
                        let mut activate: Option<String> = None;
                        for id in &tabs {
                            let title = self
                                .sessions
                                .iter()
                                .find(|session| &session.id == id)
                                .map(|session| Self::session_title(session).to_owned())
                                .unwrap_or_else(|| id.clone());
                            let active =
                                self.selected.as_deref() == Some(id.as_str()) && !self.compose_open;
                            egui::Frame::new()
                                .fill(if active {
                                    palette.surface_inset
                                } else {
                                    egui::Color32::TRANSPARENT
                                })
                                .corner_radius(egui::CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(10, 5))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let dot = if active {
                                            palette.accent
                                        } else {
                                            palette.label_quaternary
                                        };
                                        let (rect, _) = ui.allocate_exact_size(
                                            egui::Vec2::splat(6.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().circle_filled(rect.center(), 3.0, dot);
                                        let label = truncate(title.as_str(), 22);
                                        if Button::new(label.as_str())
                                            .variant(ButtonVariant::Ghost)
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                        {
                                            activate = Some(id.clone());
                                        }
                                        if IconButton::new(Icon::Close, "关闭标签")
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                        {
                                            close_tab = Some(id.clone());
                                        }
                                    });
                                });
                        }
                        if self.compose_open {
                            egui::Frame::new()
                                .fill(palette.surface_inset)
                                .corner_radius(egui::CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(10, 5))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(t!("新会话"))
                                            .size(12.0)
                                            .color(palette.label_primary),
                                    );
                                });
                        }
                        if IconButton::new(Icon::Plus, "新建标签")
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            self.new_session(None);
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
                        if let Some(id) = activate {
                            self.select_session(id);
                        }
                    });
                });
        }
        let mut submitted = false;
        let mut queued = false;
        let mut drill_request: Option<String> = None;
        let mut decisions: Vec<UiAction> = Vec::new();
        if self.module == Module::Sessions {
            egui::Panel::bottom("native-composer")
                .frame(egui::Frame::new().fill(palette.bg_page))
                .show(root, |ui| {
                    ui.add_space(8.0);
                    let experts: Vec<(String, String, bool)> = self
                        .events
                        .iter()
                        .filter(|event| event.kind == "delegate.started")
                        .filter_map(|event| {
                            let child = payload_str(event, "childTurnId");
                            if child.is_empty() {
                                return None;
                            }
                            let agent = payload_str(event, "agentId");
                            let waiting = self.events.iter().any(|other| {
                                other.turn_id.as_deref() == Some(child.as_str())
                                    && ((other.kind == "permission.ask"
                                        && !self
                                            .decided_approvals
                                            .contains(&payload_str(other, "approvalId")))
                                        || (other.kind == "ask_user.pending"
                                            && !self
                                                .answered_asks
                                                .contains(&payload_str(other, "askId"))))
                            });
                            Some((agent, child, waiting))
                        })
                        .collect();
                    if !experts.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.add_space(18.0);
                            for (agent, child, waiting) in &experts {
                                let label = if *waiting {
                                    format!("{agent} · 等待处理")
                                } else {
                                    format!("{agent} · 专家回合")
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
                        ui.add_space(6.0);
                    }
                    let mut remove_attachment = None;
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(18.0);
                        if Button::new(t!("添加图片"))
                            .icon(Icon::Plus)
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            self.attach_open = true;
                            self.attach_error = None;
                        }
                        let primaries: Vec<(String, &str)> = self
                            .agents
                            .iter()
                            .filter(|agent| agent.mode != "subagent")
                            .map(|agent| {
                                let label = if agent.name.is_empty() {
                                    agent.id.as_str()
                                } else {
                                    agent.name.as_str()
                                };
                                (agent.id.clone(), label)
                            })
                            .collect();
                        if !primaries.is_empty() {
                            if self.send_agent.is_empty() {
                                self.send_agent = primaries[0].0.clone();
                            }
                            Select::new("native-send-agent", &mut self.send_agent, &primaries)
                                .width(140.0)
                                .show(ui);
                        }
                        let models: Vec<(String, &str)> = self
                            .models
                            .iter()
                            .map(|model| (model.id.clone(), model.id.as_str()))
                            .collect();
                        if !models.is_empty() {
                            if self.send_model.is_empty() {
                                self.send_model = models[0].0.clone();
                            }
                            Select::new("native-send-model", &mut self.send_model, &models)
                                .width(220.0)
                                .show(ui);
                        }
                        let attachments = self.attachments.clone();
                        for (index, attachment) in attachments.iter().enumerate() {
                            egui::Frame::new()
                                .fill(palette.surface_inset)
                                .corner_radius(egui::CornerRadius::same(theme.radius.button))
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        if let Some(texture) = self.attach_thumb(&ctx, attachment) {
                                            ui.add(
                                                egui::Image::new(&texture)
                                                    .fit_to_exact_size(egui::Vec2::splat(28.0))
                                                    .corner_radius(egui::CornerRadius::same(4)),
                                            );
                                        }
                                        ui.label(
                                            RichText::new(truncate(attachment.name.as_str(), 28))
                                                .size(12.0)
                                                .color(palette.label_secondary),
                                        );
                                        Badge::new(attachment.size_label())
                                            .bordered(false)
                                            .show(ui);
                                        if IconButton::new(Icon::Close, "移除附件")
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                        {
                                            remove_attachment = Some(index);
                                        }
                                    });
                                });
                        }
                    });
                    if let Some(index) = remove_attachment {
                        self.attachments.remove(index);
                    }
                    let pending: Vec<&EventDto> = self
                        .events
                        .iter()
                        .filter(|event| {
                            (event.kind == "permission.ask"
                                && !self
                                    .decided_approvals
                                    .contains(&payload_str(event, "approvalId")))
                                || (event.kind == "ask_user.pending"
                                    && !self.answered_asks.contains(&payload_str(event, "askId")))
                        })
                        .collect();
                    if !pending.is_empty() {
                        egui::Frame::new()
                            .fill(palette.warning_surface)
                            .corner_radius(egui::CornerRadius::same(theme.radius.card))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.set_max_width(860.0);
                                for event in &pending {
                                    if event.kind == "permission.ask" {
                                        let id = payload_str(event, "approvalId");
                                        ui.horizontal_wrapped(|ui| {
                                            Badge::new("审批").tone(Tone::Warning).show(ui);
                                            ui.label(
                                                RichText::new(truncate(
                                                    payload_str(event, "tool").as_str(),
                                                    30,
                                                ))
                                                .size(11.0)
                                                .color(palette.label_secondary),
                                            );
                                            if Button::new("允许一次")
                                                .size(ControlSize::Small)
                                                .show(ui)
                                                .clicked()
                                            {
                                                decisions.push(UiAction::Approval {
                                                    id: id.clone(),
                                                    approved: true,
                                                    scope: "once".to_owned(),
                                                });
                                            }
                                            if Button::danger(t!("删除"))
                                                .size(ControlSize::Small)
                                                .show(ui)
                                                .clicked()
                                            {
                                                decisions.push(UiAction::Approval {
                                                    id: id.clone(),
                                                    approved: false,
                                                    scope: "once".to_owned(),
                                                });
                                            }
                                        });
                                    } else {
                                        let id = payload_str(event, "askId");
                                        ui.horizontal_wrapped(|ui| {
                                            Badge::new("提问").tone(Tone::Warning).show(ui);
                                            ui.label(
                                                RichText::new(truncate(
                                                    payload_str(event, "question").as_str(),
                                                    40,
                                                ))
                                                .size(11.0)
                                                .color(palette.label_secondary),
                                            );
                                            for option in payload_strings(event, "options")
                                                .into_iter()
                                                .take(3)
                                            {
                                                if Button::new(option.as_str())
                                                    .size(ControlSize::Small)
                                                    .show(ui)
                                                    .clicked()
                                                {
                                                    decisions.push(UiAction::Ask {
                                                        id: id.clone(),
                                                        answer: option.clone(),
                                                    });
                                                }
                                            }
                                        });
                                    }
                                }
                            });
                        ui.add_space(6.0);
                    }
                    let skill_tokens: Vec<String> = self
                        .draft
                        .split_whitespace()
                        .take_while(|token| token.starts_with('/'))
                        .map(|token| token.trim_start_matches('/').to_owned())
                        .collect();
                    if !skill_tokens.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.add_space(18.0);
                            for token in &skill_tokens {
                                egui::Frame::new()
                                    .fill(palette.accent_surface)
                                    .corner_radius(egui::CornerRadius::same(theme.radius.button))
                                    .inner_margin(Margin::symmetric(6, 2))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(format!("/{token}"))
                                                    .size(11.0)
                                                    .color(palette.accent),
                                            );
                                            if IconButton::new(Icon::Close, "移除技能")
                                                .size(ControlSize::Small)
                                                .show(ui)
                                                .clicked()
                                            {
                                                self.draft = self
                                                    .draft
                                                    .replacen(format!("/{token} ").as_str(), "", 1)
                                                    .replacen(format!("/{token}").as_str(), "", 1);
                                            }
                                        });
                                    });
                            }
                        });
                    }
                    let experts: Vec<(String, String)> = self
                        .agents
                        .iter()
                        .filter(|agent| agent.mode == "subagent")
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
                    if self.show_experts && !experts.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.add_space(18.0);
                            ui.label(
                                RichText::new(t!("专家"))
                                    .size(11.0)
                                    .color(palette.label_tertiary),
                            );
                            for (id, name) in experts.iter().take(8) {
                                let selected = self.summon_experts.contains(id);
                                if Button::new(name.as_str())
                                    .size(ControlSize::Small)
                                    .variant(ButtonVariant::Ghost)
                                    .selected(selected)
                                    .show(ui)
                                    .clicked()
                                    && !self.summon_experts.remove(id)
                                {
                                    self.summon_experts.insert(id.clone());
                                }
                            }
                        });
                    }
                    let slash_query = self
                        .draft
                        .strip_prefix('/')
                        .filter(|rest| !rest.contains(char::is_whitespace))
                        .map(|rest| rest.to_lowercase());
                    if let Some(query) = slash_query {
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
                        let skills = self.skills.value().cloned().unwrap_or_default();
                        let matches: Vec<_> = skills
                            .iter()
                            .filter(|skill| {
                                query.is_empty()
                                    || skill.id.to_lowercase().contains(&query)
                                    || skill.name.to_lowercase().contains(&query)
                            })
                            .take(6)
                            .collect();
                        if !matches.is_empty() {
                            egui::Frame::new()
                                .fill(palette.bg_elevated)
                                .stroke(Stroke::new(1.0, palette.border_subtle))
                                .corner_radius(egui::CornerRadius::same(theme.radius.card))
                                .inner_margin(Margin::symmetric(8, 6))
                                .show(ui, |ui| {
                                    ui.set_max_width(420.0);
                                    for skill in matches {
                                        let label = format!("/{}  {}", skill.id, skill.name);
                                        if Button::new(label.as_str())
                                            .variant(ButtonVariant::Ghost)
                                            .size(ControlSize::Small)
                                            .full_width()
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.draft = format!("/{} ", skill.id);
                                        }
                                    }
                                });
                        }
                    }
                    ui.add_space(6.0);
                    ui.horizontal_top(|ui| {
                        ui.add_space(18.0);
                        ui.vertical(|ui| {
                            ui.set_max_width((ui.available_width() - 18.0).min(980.0));
                            let mut slash_request = false;
                            let mut composer =
                                Composer::new("native-composer-input", &mut self.draft)
                                    .placeholder(if self.compose_open {
                                        "输入会话目标，或键入 / 打开命令..."
                                    } else {
                                        "继续输入，或键入 / 打开命令..."
                                    })
                                    .rows(3)
                                    .enabled(
                                        !self.sending
                                            && (self.selected.is_some() || self.compose_open),
                                    )
                                    .toolbar_left(|ui| {
                                        if IconButton::new(Icon::Plus, "添加附件")
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.attach_open = true;
                                            self.attach_error = None;
                                        }
                                        if IconButton::new(Icon::Sparkles, "技能命令")
                                            .show(ui)
                                            .clicked()
                                        {
                                            slash_request = true;
                                        }
                                        if IconButton::new(Icon::Grid, t!("专家"))
                                            .selected(self.show_experts)
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.show_experts = !self.show_experts;
                                        }
                                    })
                                    .toolbar_right(|ui| {
                                        let efforts = [
                                            ("off".to_owned(), "off"),
                                            ("low".to_owned(), "low"),
                                            ("medium".to_owned(), "medium"),
                                            ("high".to_owned(), "high"),
                                        ];
                                        Select::new("native-effort", &mut self.effort, &efforts)
                                            .width(90.0)
                                            .show(ui);
                                        let models: Vec<(String, String)> = self
                                            .models
                                            .iter()
                                            .map(|model| (model.id.clone(), model.id.clone()))
                                            .collect();
                                        if !models.is_empty() {
                                            if self.send_model.is_empty() {
                                                self.send_model = models[0].0.clone();
                                            }
                                            let options: Vec<(String, &str)> = models
                                                .iter()
                                                .map(|(id, _)| (id.clone(), id.as_str()))
                                                .collect();
                                            Select::new(
                                                "native-send-model",
                                                &mut self.send_model,
                                                &options,
                                            )
                                            .width(220.0)
                                            .show(ui);
                                        }
                                    })
                                    .footer(|ui| {
                                        ui.horizontal(|ui| {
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
                                                if self.send_agent.is_empty() {
                                                    self.send_agent = primaries[0].0.clone();
                                                }
                                                let options: Vec<(String, &str)> = primaries
                                                    .iter()
                                                    .map(|(id, name)| (id.clone(), name.as_str()))
                                                    .collect();
                                                let mut agent = self.send_agent.clone();
                                                if Select::new(
                                                    "native-send-agent",
                                                    &mut agent,
                                                    &options,
                                                )
                                                .width(120.0)
                                                .show(ui)
                                                .changed()
                                                {
                                                    self.send_agent = agent.clone();
                                                    if let Some(id) = self.selected.clone() {
                                                        if self.network {
                                                            let api = self.api.clone();
                                                            let ctx = self.ctx.clone();
                                                            std::thread::spawn(move || {
                                                                let _ = api.patch_session(
                                                            &id,
                                                            serde_json::json!({ "agentId": agent }),
                                                        );
                                                                ctx.request_repaint();
                                                            });
                                                        }
                                                    }
                                                }
                                            }
                                            let mut plan = self.plan_mode;
                                            if Switch::new(&mut plan, t!("计划")).show(ui).changed()
                                            {
                                                self.plan_mode = plan;
                                                if let Some(id) = self.selected.clone() {
                                                    if self.network {
                                                        let api = self.api.clone();
                                                        let ctx = self.ctx.clone();
                                                        std::thread::spawn(move || {
                                                            let _ = api.patch_session(
                                                        &id,
                                                        serde_json::json!({ "planMode": plan }),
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
                                            if !branch.is_empty() {
                                                Badge::new(format!("⌥ {branch}"))
                                                    .bordered(false)
                                                    .show(ui);
                                            }
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    let prompt = self
                                                        .events
                                                        .iter()
                                                        .rev()
                                                        .find(|event| event.kind == "llm.usage")
                                                        .map(|event| {
                                                            event.payload["promptTokens"]
                                                                .as_i64()
                                                                .unwrap_or(0)
                                                        })
                                                        .unwrap_or(0);
                                                    let total: i64 = self
                                                        .events
                                                        .iter()
                                                        .filter(|event| event.kind == "llm.usage")
                                                        .map(|event| {
                                                            event.payload["promptTokens"]
                                                                .as_i64()
                                                                .unwrap_or(0)
                                                                + event.payload["completionTokens"]
                                                                    .as_i64()
                                                                    .unwrap_or(0)
                                                        })
                                                        .sum();
                                                    let pct = (prompt as f64 / 1_000_000.0 * 100.0)
                                                        .round()
                                                        as i64;
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{}/1.0M  {}%  Σ{}",
                                                            crate::modules::format_compact(prompt),
                                                            pct,
                                                            crate::modules::format_compact(total)
                                                        ))
                                                        .size(11.0)
                                                        .color(palette.label_quaternary),
                                                    );
                                                },
                                            );
                                        });
                                    });
                            if !self.compose_open {
                                composer = composer.queue_label(t!("加入队列"));
                            }
                            let result = composer.show(ui);
                            submitted = result.submitted;
                            queued = result.queued;
                            if slash_request && !self.draft.starts_with('/') {
                                self.draft = format!("/{}", self.draft);
                            }
                        });
                        ui.add_space(18.0);
                    });
                    ui.add_space(10.0);
                });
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
        let mut cancel_compose = false;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette.bg_page))
            .show(root, |ui| {
                if self.module == Module::Settings {
                    self.settings_view(ui, &theme);
                    return;
                }
                if self.module != Module::Sessions {
                    self.module_view(ui, &theme);
                    return;
                }
                ui.add_space(14.0);
                ui.horizontal_top(|ui| {
                    ui.add_space(22.0);
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - 22.0).min(860.0));
                        if self.compose_open {
                            if self.compose_header(ui, &theme) {
                                cancel_compose = true;
                            }
                        } else {
                            self.session_header(ui, &theme);
                        }
                        if let Some(error) = &self.error {
                            Notice::danger(t!("后端请求失败")).body(error).show(ui);
                            ui.add_space(10.0);
                        }
                    });
                });
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.add_space(8.0);
                        ui.horizontal_top(|ui| {
                            ui.add_space(22.0);
                            ui.vertical(|ui| {
                                ui.set_max_width((ui.available_width() - 22.0).min(860.0));
                                if self.compose_open {
                                    self.compose_welcome(ui, &theme);
                                } else {
                                    self.timeline(ui, &theme, &mut actions);
                                }
                                ui.add_space(32.0);
                            });
                        });
                    });
            });
        if cancel_compose {
            self.cancel_compose();
        }
        for action in actions {
            self.perform_action(action);
        }

        if new_project_request {
            self.project_name.clear();
            self.project_directory.clear();
            self.project_open = true;
        }
        if let Some((path, diff)) = self.ai_diff.clone() {
            let mut open = true;
            let mut apply_selected = false;
            let mut apply_all = false;
            let hunks = split_hunks(&diff.patch);
            danmo_ui::widgets::Dialog::new("native-ai-diff", "AI 审查 diff")
                .width(720.0)
                .show(&ctx, &mut open, |ui| {
                    ui.label(
                        RichText::new(path.as_str())
                            .size(12.0)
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
                                        RichText::new(truncate(hunk.as_str(), 400))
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
                        if Button::primary("接受所选").show(ui).clicked() {
                            apply_selected = true;
                        }
                        if Button::new("全部接受").show(ui).clicked() {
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
        self.show_sidebar_dialogs(&ctx);
        self.toasts.show(&ctx);
        let prefs = crate::prefs::Prefs {
            rail_collapsed: self.rail_collapsed,
            right_tab: self.right_tab,
            drawer_open: self.inspector_open,
            session_view: self.session_view,
            fold_tools: self.traj_fold_tools,
        };
        if prefs != self.prefs_saved {
            crate::prefs::save(&prefs);
            self.prefs_saved = prefs;
        }
    }

    /// Returns `true` when the user cancels the draft.
    fn compose_header(&mut self, ui: &mut egui::Ui, theme: &Theme) -> bool {
        let mut cancel = false;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(t!("新会话"))
                    .size(22.0)
                    .strong()
                    .color(theme.palette.label_primary),
            );
            if let Some(project) = self.compose_project_label() {
                Badge::new(project).bordered(false).show(ui);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if IconButton::new(Icon::Close, "取消新会话")
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    cancel = true;
                }
            });
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let mut ordered: Vec<&AgentDto> = self.agents.iter().collect();
            ordered.sort_by_key(|agent| agent.mode == "subagent");
            let agents: Vec<(String, &str)> = ordered
                .into_iter()
                .map(|agent| {
                    let label = if agent.name.is_empty() {
                        agent.id.as_str()
                    } else {
                        agent.name.as_str()
                    };
                    (agent.id.clone(), label)
                })
                .collect();
            if !agents.is_empty() {
                Select::new("native-compose-agent", &mut self.compose_agent, &agents)
                    .width(180.0)
                    .show(ui);
            }
            let models: Vec<(String, &str)> = self
                .models
                .iter()
                .map(|model| (model.id.clone(), model.id.as_str()))
                .collect();
            if !models.is_empty() {
                Select::new("native-compose-model", &mut self.compose_model, &models)
                    .width(240.0)
                    .show(ui);
            }
        });
        ui.add_space(12.0);
        cancel
    }

    fn compose_welcome(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        ui.add_space(60.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("开始新会话")
                    .size(20.0)
                    .strong()
                    .color(theme.palette.label_primary),
            );
            ui.add_space(8.0);
            let project = self.compose_project_label();
            let description = match project {
                Some(project) => {
                    format!("选择项目与模型，描述目标，Agent 会在「{project}」执行并展示 Trace。")
                }
                None => "选择项目与模型，描述目标，Agent 会在工作区执行并展示 Trace。".to_owned(),
            };
            ui.label(
                RichText::new(description)
                    .size(13.0)
                    .color(theme.palette.label_secondary),
            );
            ui.add_space(20.0);
            let suggestions = [
                "梳理当前项目结构并给出改进建议",
                "查找并解释最近改动相关的核心代码",
                "写一份简短的任务计划，再逐步实现",
            ];
            for suggestion in suggestions {
                if Button::new(suggestion)
                    .variant(ButtonVariant::Secondary)
                    .show(ui)
                    .clicked()
                {
                    self.draft = suggestion.to_owned();
                }
                ui.add_space(8.0);
            }
            ui.add_space(12.0);
            ui.label(
                RichText::new("准备就绪 — 在下方 Composer 输入并发送。")
                    .size(12.0)
                    .color(theme.palette.label_tertiary),
            );
        });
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
            self.toasts.success(&self.ctx, "已还原（演示数据）");
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.ai_review_revert(&session, &turn_id, &path) {
                Ok(()) => Loaded::Toast {
                    success: true,
                    message: format!("已还原 {path}"),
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
            self.toasts.success(&self.ctx, "已接受（演示数据）");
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

    fn ai_apply(&mut self, turn_id: String, path: String) {
        let Some(session) = self.selected.clone() else {
            return;
        };
        if !self.network {
            self.toasts.success(&self.ctx, "已接受（演示数据）");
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

    fn download_turn_log(&mut self) {
        let Some(session) = self.selected.clone() else {
            return;
        };
        let Some(turn) = self.turns.last().map(|turn| turn.id.clone()) else {
            self.toasts.danger(&self.ctx, "没有可下载的回合");
            return;
        };
        if !self.network {
            self.toasts.success(&self.ctx, "已下载日志（演示数据）");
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
                            message: format!("已保存 {}", path.display()),
                        },
                        Err(error) => Loaded::Toast {
                            success: false,
                            message: format!("写入失败：{error}"),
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
            self.toasts.danger(&self.ctx, "没有可快照的回合");
            return;
        };
        let paths: Vec<String> = self
            .file_changes
            .value()
            .map(|changes| changes.iter().map(|c| c.path.clone()).collect())
            .unwrap_or_default();
        if paths.is_empty() {
            self.toasts.danger(&self.ctx, "本回合没有文件变更");
            return;
        }
        if !self.network {
            self.toasts.success(&self.ctx, "已创建快照（演示数据）");
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.create_snapshots(&session, &turn, &paths) {
                Ok(()) => Loaded::Toast {
                    success: true,
                    message: format!("已快照 {} 个文件", paths.len()),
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

    fn toggle_right_drawer(&mut self, tab: usize) {
        if self.inspector_open && self.right_tab == tab {
            self.inspector_open = false;
            return;
        }
        self.right_tab = tab;
        self.inspector_open = true;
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

    fn session_board(&mut self, ui: &mut egui::Ui) {
        let filter = self.sidebar_filter.trim().to_lowercase();
        let mut waiting: Vec<&SessionDto> = Vec::new();
        let mut running: Vec<&SessionDto> = Vec::new();
        let mut idle: Vec<&SessionDto> = Vec::new();
        for session in &self.sessions {
            if session.status == "archived" {
                continue;
            }
            if !filter.is_empty() {
                let title = Self::session_title(session).to_lowercase();
                if !title.contains(&filter) && !session.content.to_lowercase().contains(&filter) {
                    continue;
                }
            }
            let (_, label) = session_state(session, &self.activity);
            match label {
                "等待审批" | "等待回答" => waiting.push(session),
                "运行中" => running.push(session),
                _ => {
                    if session.status == "active" || session.status.is_empty() {
                        idle.push(session);
                    }
                }
            }
        }
        let by_updated = |a: &&SessionDto, b: &&SessionDto| {
            let ta = a
                .updated_at
                .as_deref()
                .unwrap_or(a.created_at.as_deref().unwrap_or(""));
            let tb = b
                .updated_at
                .as_deref()
                .unwrap_or(b.created_at.as_deref().unwrap_or(""));
            tb.cmp(ta)
        };
        waiting.sort_by(by_updated);
        running.sort_by(by_updated);
        idle.sort_by(by_updated);
        idle.truncate(40);
        let groups = [("等待中", waiting), ("运行中", running), ("空闲", idle)];
        let mut clicked = None;
        let mut any = false;
        for (label, items) in groups {
            if items.is_empty() {
                continue;
            }
            any = true;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(label)
                        .size(11.0)
                        .color(ui.danmo_theme().palette.label_tertiary),
                );
                Badge::new(items.len().to_string()).bordered(false).show(ui);
            });
            ui.add_space(4.0);
            for session in items {
                let selected = self.selected.as_deref() == Some(session.id.as_str());
                let time = short_time(session.updated_at.as_deref());
                let (tone, state_label) = session_state(session, &self.activity);
                let mut row = ListRow::new(Self::session_title(session))
                    .dot(tone)
                    .trailing(time.as_str())
                    .selected(selected);
                if !state_label.is_empty() {
                    row = row.badge(state_label, tone);
                }
                if row.show(ui).clicked() {
                    clicked = Some(session.id.clone());
                }
            }
            ui.add_space(8.0);
        }
        if !any {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(t!("暂无匹配会话"))
                        .size(12.0)
                        .color(ui.danmo_theme().palette.label_tertiary),
                );
            });
        }
        if let Some(id) = clicked {
            self.select_session(id);
            self.open_module(Module::Sessions);
        }
    }

    fn session_header(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let Some(session) = self.current().cloned() else {
            return;
        };
        ui.label(
            RichText::new(Self::session_title(&session))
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
            if IconButton::new(Icon::Copy, t!("复制会话 ID"))
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                self.ctx.copy_text(session.id.clone());
                self.toasts.success(&self.ctx, "已复制会话 ID");
            }
            if IconButton::new(Icon::FileText, t!("下载回合日志"))
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                self.download_turn_log();
            }
            if IconButton::new(Icon::Check, t!("创建快照"))
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                self.create_snapshots();
            }
        });
        let running_turn = self
            .activity
            .get(&session.id)
            .and_then(|activity| activity.running_turn_id.clone())
            .or_else(|| {
                self.turns
                    .iter()
                    .rev()
                    .find(|turn| turn.status == "running")
                    .map(|turn| turn.id.clone())
            });
        let resumable = self
            .turns
            .iter()
            .rev()
            .find(|turn| {
                matches!(
                    turn.status.as_str(),
                    "failed" | "cancelled" | "canceled" | "error"
                )
            })
            .map(|turn| turn.id.clone());
        let mut cancel = None;
        let mut resume = None;
        if running_turn.is_some() || resumable.is_some() {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if let Some(turn) = running_turn {
                    if Button::danger(t!("取消运行"))
                        .icon(Icon::Stop)
                        .size(ControlSize::Small)
                        .enabled(!self.turn_busy)
                        .show(ui)
                        .clicked()
                    {
                        cancel = Some(turn);
                    }
                } else if let Some(turn) = resumable {
                    if Button::new(t!("继续运行"))
                        .icon(Icon::Play)
                        .size(ControlSize::Small)
                        .enabled(!self.turn_busy)
                        .show(ui)
                        .clicked()
                    {
                        resume = Some(turn);
                    }
                }
                if self.turn_busy {
                    Spinner::new().show(ui);
                }
            });
        }
        ui.add_space(8.0);
        let todo_count = plan::from_events(&self.events)
            .map(|doc| doc.todos.len())
            .unwrap_or(0);
        let change_count = self
            .changes
            .as_ref()
            .map(|changes| changes.changes.len())
            .unwrap_or(0);
        let memory_count = self.memories.value().map(|items| items.len()).unwrap_or(0);
        let table_count = self.tables.value().map(|items| items.len()).unwrap_or(0);
        let toolbar: [(usize, Icon, &str, usize); 8] = [
            (TAB_PLAN, Icon::Sparkles, "计划", todo_count),
            (TAB_FILES, Icon::FileText, "文件", 0),
            (TAB_MEMORY, Icon::List, "记忆", memory_count),
            (TAB_TABLES, Icon::Grid, "表格", table_count),
            (TAB_CHANGES, Icon::GitBranch, "变更", change_count),
            (TAB_TERMINAL, Icon::Terminal, "终端", 0),
            (TAB_TRAJECTORY, Icon::Code, "轨迹", 0),
            (TAB_INSPECTOR, Icon::Sliders, "检查器", 0),
        ];
        let mut toggle_tab = None;
        egui::Frame::new()
            .fill(theme.palette.surface_inset)
            .corner_radius(egui::CornerRadius::same(theme.radius.pill))
            .inner_margin(Margin::symmetric(6, 3))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (index, icon, label, count) in toolbar {
                        let active = self.inspector_open && self.right_tab == index;
                        let text = if count > 0 {
                            format!("{label} {count}")
                        } else {
                            label.to_owned()
                        };
                        if Button::new(text.as_str())
                            .icon(icon)
                            .size(ControlSize::Small)
                            .variant(ButtonVariant::Ghost)
                            .selected(active)
                            .show(ui)
                            .clicked()
                        {
                            toggle_tab = Some(index);
                        }
                    }
                });
            });
        ui.add_space(14.0);
        if let Some(index) = toggle_tab {
            self.toggle_right_drawer(index);
        }
        if let Some(turn) = cancel {
            self.cancel_running_turn(turn);
        }
        if let Some(turn) = resume {
            self.resume_turn(turn);
        }
    }

    fn timeline(&mut self, ui: &mut egui::Ui, theme: &Theme, actions: &mut Vec<UiAction>) {
        self.load_session_extras();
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
                EmptyState::new(Icon::Sparkles, t!("没有可显示的内容"))
                    .description(t!("选择左侧会话，或刷新以读取后端数据。"))
                    .show(ui);
            }
            return;
        }

        let mut latest_tool: HashMap<String, i64> = HashMap::new();
        for event in &self.events {
            if event.kind.starts_with("tool.") {
                latest_tool.insert(tool_key(event), event.seq);
            }
        }

        let mut child_links: HashMap<String, String> = HashMap::new();
        let mut attention: HashSet<String> = HashSet::new();
        for event in &self.events {
            match event.kind.as_str() {
                "delegate.started" => {
                    let call = payload_str(event, "callId");
                    let child = payload_str(event, "childTurnId");
                    if !call.is_empty() && !child.is_empty() {
                        child_links.insert(call, child);
                    }
                }
                "permission.ask" => {
                    let id = payload_str(event, "approvalId");
                    if !id.is_empty() && !self.decided_approvals.contains(&id) {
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
                    if !id.is_empty() && !self.answered_asks.contains(&id) {
                        if let Some(turn) = &event.turn_id {
                            attention.insert(turn.clone());
                        }
                    }
                }
                _ => {}
            }
        }

        let mut groups: Vec<(String, Vec<EventDto>)> = Vec::new();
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
                groups.push((key, Vec::new()));
                groups.len() - 1
            });
            groups[index].1.push((*event).clone());
        }

        if let Some(drill) = self.drill_stack.last().cloned() {
            ui.horizontal(|ui| {
                Badge::new(format!("专家回合 · 第 {} 层", self.drill_stack.len()))
                    .tone(Tone::Accent)
                    .show(ui);
                ui.label(
                    RichText::new(drill.as_str())
                        .size(11.0)
                        .color(theme.palette.label_quaternary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if Button::new(t!("返回全部回合"))
                        .icon(Icon::ChevronLeft)
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                    {
                        self.drill_stack.clear();
                    }
                    if self.drill_stack.len() > 1
                        && Button::new(t!("上一层"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                    {
                        actions.push(UiAction::Undrill);
                    }
                });
            });
            ui.add_space(8.0);
            groups.retain(|(key, _)| key == &drill);
            if groups.is_empty() {
                EmptyState::new(Icon::Sparkles, t!("该专家回合还没有事件"))
                    .description(t!("返回全部回合查看上下文。"))
                    .show(ui);
                return;
            }
        }

        for (index, (key, events)) in groups.iter().enumerate() {
            self.render_turn_group(
                ui,
                theme,
                key,
                events,
                index,
                &latest_tool,
                &child_links,
                &attention,
                actions,
            );
            ui.add_space(16.0);
        }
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
            self.render_file_run(ui, theme, run);
        } else if run.len() > 1 && run_kind == "repeat" {
            let last = run[run.len() - 1];
            let summary = format!("{} ×{}", tool_summary(last), run.len());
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

    fn render_file_run(&mut self, ui: &mut egui::Ui, theme: &Theme, run: &[&EventDto]) {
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
        let title = format!("文件变更 · {} 个文件", paths.len());
        egui::Frame::new()
            .fill(theme.palette.bg_base)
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
                    ui.add_space(18.0);
                    ui.label(
                        RichText::new(title)
                            .size(12.0)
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
                        "create" => "新建",
                        "delete" => "删除",
                        _ => "修改",
                    };
                    let row_title = format!("{op_label} {path}  +{add} -{del}");
                    let row_id = format!("native-file-row-{}-{path}", run[0].seq);
                    Collapse::new(row_id.as_str(), row_title.as_str())
                        .open(false)
                        .show(ui, |ui| {
                            if joined.trim().is_empty() {
                                ui.label(
                                    RichText::new("没有可显示的 diff。")
                                        .size(11.0)
                                        .color(theme.palette.label_quaternary),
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
        let name = tool_name(event);
        let status = tool_status(event);
        let summary = if summary_override.is_empty() {
            tool_summary(event)
        } else {
            summary_override.to_owned()
        };
        let id = format!("native-tool-{}", event.seq);
        let output = payload_str(event, "output");
        let detail = if !output.is_empty() {
            output
        } else if let Some(input) = event.payload.get("input") {
            serde_json::to_string_pretty(input).unwrap_or_default()
        } else {
            String::new()
        };
        let preview = detail
            .lines()
            .next()
            .map(|line| truncate(line, 90))
            .unwrap_or_default();
        let child = payload_str(event, "callId");
        let child_turn = child_links.get(&child).cloned();
        let awaiting = child_turn
            .as_deref()
            .is_some_and(|turn| attention.contains(turn));
        let mut card = ToolCard::new(&id, name.as_str())
            .status(status)
            .summary(summary.as_str())
            .preview(preview.as_str());
        if name == "delegate_agent" {
            card = card.awaiting(awaiting).awaiting_label("等待处理");
            if child_turn.is_some() {
                card = card.link("查看专家工作").default_open(true);
            }
        }
        let result = card.show(ui, |ui| {
            if name == "delegate_agent" {
                let agent = payload_str(event, "agentId");
                let goal = payload_str(event, "goal");
                ui.horizontal_wrapped(|ui| {
                    if !agent.is_empty() {
                        Badge::new(agent.as_str()).tone(Tone::Accent).show(ui);
                    }
                    if !goal.is_empty() {
                        ui.label(
                            RichText::new(truncate(goal.as_str(), 80))
                                .size(11.0)
                                .color(theme.palette.label_tertiary),
                        );
                    }
                });
                ui.add_space(4.0);
                if let Some(turn) = child_turn.clone() {
                    if Button::new(t!("查看专家工作"))
                        .icon(Icon::ArrowRight)
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                    {
                        actions.push(UiAction::Drill { turn_id: turn });
                    }
                    ui.add_space(4.0);
                }
            }
            if !detail.is_empty() {
                ui.label(
                    RichText::new(detail.as_str())
                        .font(theme.font_id(TextRole::MonoSmall))
                        .size(11.0)
                        .color(theme.palette.label_secondary),
                );
            }
        });
        if result.link_clicked {
            if let Some(turn) = child_turn {
                actions.push(UiAction::Drill { turn_id: turn });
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
        turn_index: usize,
        latest_tool: &HashMap<String, i64>,
        child_links: &HashMap<String, String>,
        attention: &HashSet<String>,
        actions: &mut Vec<UiAction>,
    ) {
        let turn = self.turns.iter().find(|turn| turn.id == key);
        let tokens: i64 = events
            .iter()
            .filter(|event| event.kind == "llm.usage")
            .map(|event| {
                event.payload["promptTokens"].as_i64().unwrap_or(0)
                    + event.payload["completionTokens"].as_i64().unwrap_or(0)
            })
            .sum();
        if let Some(turn) = turn {
            ui.horizontal_wrapped(|ui| {
                Badge::new(status_label(&turn.status))
                    .tone(status_tone(&turn.status))
                    .show(ui);
                if !turn.agent_id.is_empty() {
                    Badge::new(turn.agent_id.as_str()).bordered(false).show(ui);
                }
                if !turn.goal.is_empty() {
                    ui.label(
                        RichText::new(truncate(turn.goal.as_str(), 60))
                            .size(12.0)
                            .color(theme.palette.label_secondary),
                    );
                }
                if tokens > 0 {
                    Badge::new(format!("{} tokens", crate::modules::format_compact(tokens)))
                        .bordered(false)
                        .show(ui);
                }
            });
            ui.add_space(6.0);
        }
        let process: Vec<&EventDto> = events
            .iter()
            .filter(|event| is_process_kind(&event.kind) && event.kind != "report")
            .collect();
        let mut process_drawn = false;
        for event in events {
            if is_process_kind(&event.kind) && event.kind != "report" {
                if process_drawn {
                    continue;
                }
                process_drawn = true;
                let tool_ids: HashSet<String> = process
                    .iter()
                    .filter(|event| event.kind.starts_with("tool.") && !plan::is_plan_tool(event))
                    .map(|event| tool_key(event))
                    .collect();
                let has_pending_action = events.iter().any(|event| {
                    if event.kind == "permission.ask" {
                        let id = payload_str(event, "approvalId");
                        !id.is_empty() && !self.decided_approvals.contains(&id)
                    } else if event.kind == "ask_user.pending" {
                        let mut id = payload_str(event, "askId");
                        if id.is_empty() {
                            id = payload_str(event, "callId");
                        }
                        !id.is_empty() && !self.answered_asks.contains(&id)
                    } else {
                        false
                    }
                });
                let running = process.iter().any(|event| {
                    event.kind == "tool.running"
                        && latest_tool.get(&tool_key(event)) == Some(&event.seq)
                });
                let open = has_pending_action || running;
                let id = format!("native-turn-process-{key}");
                let turn_tokens: i64 = events
                    .iter()
                    .filter(|event| event.kind == "llm.usage")
                    .map(|event| {
                        event.payload["promptTokens"].as_i64().unwrap_or(0)
                            + event.payload["completionTokens"].as_i64().unwrap_or(0)
                    })
                    .sum();
                let title = format!(
                    "TURN {}  ·  {} tools  ·  {}",
                    turn_index + 1,
                    tool_ids.len(),
                    crate::modules::format_compact(turn_tokens)
                );
                Collapse::new(id.as_str(), title.as_str())
                    .open(open)
                    .show(ui, |ui| {
                        self.render_tool_runs(
                            ui,
                            theme,
                            &process,
                            latest_tool,
                            child_links,
                            attention,
                            actions,
                        );
                    });
                ui.add_space(10.0);
            } else {
                self.render_event(ui, theme, event, child_links, attention, actions);
            }
        }
    }

    fn render_event(
        &self,
        ui: &mut egui::Ui,
        theme: &Theme,
        event: &EventDto,
        _child_links: &HashMap<String, String>,
        _attention: &HashSet<String>,
        actions: &mut Vec<UiAction>,
    ) {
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
                let output = payload_str(event, "output");
                let detail = if !output.is_empty() {
                    output
                } else if let Some(input) = event.payload.get("input") {
                    serde_json::to_string_pretty(input).unwrap_or_default()
                } else {
                    String::new()
                };
                let preview = detail
                    .lines()
                    .next()
                    .map(|line| truncate(line, 90))
                    .unwrap_or_default();
                ToolCard::new(&id, name.as_str())
                    .status(status)
                    .summary(summary.as_str())
                    .preview(preview.as_str())
                    .show(ui, |ui| {
                        if !detail.is_empty() {
                            ui.label(
                                RichText::new(detail.as_str())
                                    .size(12.0)
                                    .color(theme.palette.label_secondary),
                            );
                        }
                    });
                ui.add_space(10.0);
            }
            "report" => {
                let status = payload_str(event, "status");
                let steps = event
                    .payload
                    .get("stepsUsed")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0);
                let summary = format!("status={status} · steps={steps}");
                Notice::success("报告已生成")
                    .body(summary.as_str())
                    .show(ui);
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
            "permission.ask" => {
                self.approval_card(ui, theme, event, actions);
                ui.add_space(10.0);
            }
            "ask_user.pending" => {
                self.ask_card(ui, theme, event, actions);
                ui.add_space(10.0);
            }
            "agent.thinking" | "context.compacted" | "capability.activated" => {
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

    pub fn current_module(&self) -> Module {
        self.module
    }

    pub fn open_module(&mut self, module: Module) {
        self.module = module;
        if module == Module::Settings && self.llm_configs.is_empty() {
            self.load_settings();
        }
    }

    fn module_view(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        ui.add_space(18.0);
        ui.horizontal_top(|ui| {
            ui.add_space(22.0);
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() - 22.0).min(1000.0));
                eprintln!(
                    "MODULE view avail={} max={:?}",
                    ui.available_width(),
                    ui.max_rect()
                );
                let ctx = ModuleCtx {
                    api: &self.api,
                    ctx: &self.ctx,
                    theme,
                    network: self.network,
                };
                match self.module {
                    Module::Workers => self.modules.agents.ui(ui, &ctx),
                    Module::Knowledge => self.modules.knowledge.ui(ui, &ctx),
                    Module::Skills => self.modules.skills.ui(ui, &ctx),
                    Module::Plugins => self.modules.plugins.ui(ui, &ctx),
                    Module::Mcp => self.modules.mcp.ui(ui, &ctx),
                    Module::Automations => self.modules.automations.ui(ui, &ctx),
                    Module::Usage => {
                        self.modules.usage.ui(ui, &ctx);
                        if let Some(session) = self.modules.usage.session_request.take() {
                            self.select_session(session);
                            self.open_module(Module::Sessions);
                        }
                    }
                    _ => {}
                }
            });
        });
        ui.add_space(24.0);
    }

    fn settings_view(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        if self.llm_configs.is_empty() && !self.settings_loading && !self.network {
            self.llm_configs = demo_llm_configs();
        }
        if self.llm_configs.is_empty() && !self.settings_loading {
            self.load_settings();
        }
        let mut tab = self.settings_tab;
        let current = tab;
        let mut back = false;
        let mut refresh = false;
        crate::modules::split_page(
            ui,
            "native-settings-split",
            |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t!("设置"))
                            .size(14.0)
                            .strong()
                            .color(theme.palette.label_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if IconButton::new(Icon::ChevronLeft, "返回会话")
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            back = true;
                        }
                        if IconButton::new(Icon::Refresh, "刷新设置")
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            refresh = true;
                        }
                    });
                });
                ui.add_space(10.0);
                let items = [
                    (0usize, Icon::Sliders, "提供商"),
                    (1, Icon::Code, "模型参数"),
                    (2, Icon::Sparkles, "Agents"),
                    (3, Icon::Palette, "外观"),
                    (4, Icon::Info, "关于"),
                    (5, Icon::Search, "搜索"),
                    (6, Icon::Sliders, "运行时"),
                    (7, Icon::Terminal, "渠道"),
                    (8, Icon::Grid, "市场"),
                ];
                for (index, icon, label) in items {
                    let active = tab == index;
                    if Button::new(label)
                        .icon(icon)
                        .variant(ButtonVariant::Ghost)
                        .selected(active)
                        .full_width()
                        .show(ui)
                        .clicked()
                    {
                        tab = index;
                    }
                    ui.add_space(2.0);
                }
            },
            |ui| {
                ui.add_space(12.0);
                ui.horizontal_top(|ui| {
                    ui.add_space(16.0);
                    ui.vertical(|ui| {
                        ui.set_max_width(ui.available_width() - 32.0);
                        match current {
                            0 => self.settings_providers(ui, theme),
                            1 => self.settings_models(ui, theme),
                            2 => self.settings_agents(ui, theme),
                            3 => self.settings_general(ui, theme),
                            5 => self.settings_search(ui, theme),
                            6 => self.settings_runtime(ui, theme),
                            7 => self.settings_channels(ui, theme),
                            8 => self.settings_market(ui, theme),
                            _ => {
                                crate::modules::field_label(ui, theme, "关于");
                                ui.label(
                                    RichText::new(format!(
                                        "Danmo Work native v{}",
                                        env!("CARGO_PKG_VERSION")
                                    ))
                                    .size(12.0)
                                    .color(theme.palette.label_secondary),
                                );
                                ui.label(
                                    RichText::new("原生壳复用现有 /api/v1；引擎未改动。")
                                        .size(12.0)
                                        .color(theme.palette.label_tertiary),
                                );
                            }
                        }
                    });
                });
            },
        );
        self.settings_tab = tab;
        if refresh {
            self.llm_configs.clear();
            self.load_settings();
        }
        if back {
            self.module = Module::Sessions;
        }
    }

    fn settings_search(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        ui.label(
            RichText::new("搜索")
                .size(18.0)
                .strong()
                .color(theme.palette.label_primary),
        );
        ui.add_space(8.0);
        let api = self.api.clone();
        let ctx = self.ctx.clone();
        self.search_cfg.ensure(&ctx, move || api.search_config());
        if self.search_form.provider.is_empty() {
            if let Some(cfg) = self.search_cfg.value() {
                self.search_form = cfg.clone();
            }
        }
        let mut save = false;
        crate::modules::field_label(ui, theme, "Provider");
        TextInput::new(&mut self.search_form.provider)
            .accessible_name("Provider")
            .show(ui);
        ui.add_space(8.0);
        crate::modules::field_label(ui, theme, "Base URL");
        TextInput::new(&mut self.search_form.base_url)
            .accessible_name("Base URL")
            .show(ui);
        ui.add_space(8.0);
        crate::modules::field_label(ui, theme, "Max Results");
        let mut max = self.search_form.max_results as f32;
        if Slider::new(&mut max)
            .range(1.0, 20.0)
            .step(1.0)
            .show(ui)
            .changed()
        {
            self.search_form.max_results = max as i64;
        }
        crate::modules::bottom_bar(ui, theme, "⌘S 保存", |ui| {
            if Button::primary("保存").show(ui).clicked() {
                save = true;
            }
        });
        if save {
            let body = serde_json::to_value(&self.search_form).unwrap_or_default();
            if self.network {
                let api = self.api.clone();
                let ctx = self.ctx.clone();
                std::thread::spawn(move || {
                    let _ = api.put_search_config(body);
                    ctx.request_repaint();
                });
            }
            self.toasts.success(&self.ctx, "已保存搜索配置");
        }
    }

    fn settings_runtime(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        ui.label(
            RichText::new("运行时")
                .size(18.0)
                .strong()
                .color(theme.palette.label_primary),
        );
        ui.add_space(8.0);
        let api = self.api.clone();
        let ctx = self.ctx.clone();
        self.app_cfg.ensure(&ctx, move || api.app_config());
        let cfg = self.app_cfg.value().cloned().unwrap_or_default();
        let runtime = &cfg["runtime"];
        ScrollArea::vertical()
            .id_salt("native-settings-runtime")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(obj) = runtime.as_object() {
                    for (key, value) in obj {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(key.as_str())
                                    .size(12.0)
                                    .color(theme.palette.label_tertiary),
                            );
                            ui.add_space(16.0);
                            ui.label(
                                RichText::new(value.to_string())
                                    .size(12.0)
                                    .color(theme.palette.label_secondary),
                            );
                        });
                        ui.add_space(4.0);
                    }
                } else {
                    ui.label(
                        RichText::new("无运行时配置")
                            .size(12.0)
                            .color(theme.palette.label_tertiary),
                    );
                }
            });
    }

    fn settings_channels(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        ui.label(
            RichText::new("渠道")
                .size(18.0)
                .strong()
                .color(theme.palette.label_primary),
        );
        ui.add_space(8.0);
        let api = self.api.clone();
        let ctx = self.ctx.clone();
        self.channels_cfg.ensure(&ctx, move || {
            let mut out = serde_json::Map::new();
            for channel in ["weixin", "feishu", "wecom", "qq"] {
                let value = api
                    .get_json::<serde_json::Value>(&format!("/channels/{channel}/status"))
                    .unwrap_or_default();
                out.insert(channel.to_owned(), value);
            }
            Ok(serde_json::Value::Object(out))
        });
        let cfg = self.channels_cfg.value().cloned().unwrap_or_default();
        ScrollArea::vertical()
            .id_salt("native-settings-channels")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(obj) = cfg.as_object() {
                    for (channel, value) in obj {
                        let enabled = value["enabled"].as_bool().unwrap_or(false);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(channel.as_str())
                                    .size(12.0)
                                    .color(theme.palette.label_secondary),
                            );
                            Badge::new(if enabled { "已启用" } else { "未启用" })
                                .tone(if enabled {
                                    Tone::Success
                                } else {
                                    Tone::Neutral
                                })
                                .bordered(false)
                                .show(ui);
                        });
                        ui.add_space(6.0);
                    }
                }
            });
    }

    fn settings_market(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        ui.label(
            RichText::new("市场")
                .size(18.0)
                .strong()
                .color(theme.palette.label_primary),
        );
        ui.add_space(8.0);
        let api = self.api.clone();
        let ctx = self.ctx.clone();
        self.market_sources
            .ensure(&ctx, move || api.get_json("/market/sources"));
        let sources = self.market_sources.value().cloned().unwrap_or_default();
        ScrollArea::vertical()
            .id_salt("native-settings-market")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(items) = sources["sources"].as_array() {
                    for source in items {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(source["name"].as_str().unwrap_or_default())
                                    .size(12.0)
                                    .color(theme.palette.label_secondary),
                            );
                            Badge::new(source["kind"].as_str().unwrap_or_default())
                                .bordered(false)
                                .show(ui);
                        });
                        ui.add_space(6.0);
                    }
                } else {
                    ui.label(
                        RichText::new("市场未配置")
                            .size(12.0)
                            .color(theme.palette.label_tertiary),
                    );
                }
            });
    }

    fn settings_providers(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        ui.label(
            RichText::new("提供商")
                .size(18.0)
                .strong()
                .color(theme.palette.label_primary),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("管理 LLM 提供商与模型列表，已启用的模型将在任务中可用。")
                .size(12.0)
                .color(theme.palette.label_tertiary),
        );
        ui.add_space(12.0);
        let configs = self.llm_configs.clone();
        let mut edit: Option<String> = None;
        let mut delete: Option<String> = None;
        ScrollArea::vertical()
            .id_salt("native-providers-scroll")
            .auto_shrink([false, false])
            .max_height(ui.available_height() - 70.0)
            .show(ui, |ui| {
                for config in &configs {
                    ui.horizontal(|ui| {
                        crate::modules::avatar(ui, theme, &config.name);
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(config.name.as_str())
                                    .size(13.0)
                                    .strong()
                                    .color(theme.palette.label_primary),
                            );
                            ui.label(
                                RichText::new(config.provider.as_str())
                                    .size(11.0)
                                    .color(theme.palette.label_quaternary),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if Button::danger("删除")
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                delete = Some(config.id.clone());
                            }
                            if Button::new("编辑")
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                edit = Some(config.id.clone());
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        for model in &config.models {
                            if model.enabled {
                                Badge::new(model.name.as_str()).show(ui);
                            } else {
                                Badge::new(format!("{} 已禁用", model.name))
                                    .tone(Tone::Neutral)
                                    .bordered(false)
                                    .show(ui);
                            }
                        }
                    });
                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(8.0);
                }
            });
        let mut add = false;
        crate::modules::bottom_bar(ui, theme, "添加提供商以配置模型", |ui| {
            if Button::primary("添加提供商").show(ui).clicked() {
                add = true;
            }
        });
        if add {
            self.provider_edit = None;
            self.provider_form = (
                "openai".to_owned(),
                String::new(),
                String::new(),
                String::new(),
            );
            self.provider_open = true;
        }
        if let Some(id) = edit {
            if let Some(config) = configs.iter().find(|c| c.id == id) {
                self.provider_edit = Some(id);
                self.provider_form = (
                    config.provider.clone(),
                    config.name.clone(),
                    config.base_url.clone(),
                    String::new(),
                );
                self.provider_open = true;
            }
        }
        if let Some(id) = delete {
            self.delete_provider(id);
        }
    }

    fn settings_models(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        if self.settings_loading {
            for _ in 0..4 {
                Skeleton::new(ui.available_width(), 14.0).show(ui);
                ui.add_space(10.0);
            }
            return;
        }
        if let Some(error) = &self.settings_error {
            Notice::danger(t!("读取模型配置失败"))
                .body(error.as_str())
                .show(ui);
            return;
        }
        if self.llm_configs.is_empty() {
            EmptyState::new(Icon::Sliders, t!("还没有模型服务"))
                .description(t!("在 Web 设置中添加 provider 后，这里会自动出现。"))
                .show(ui);
            return;
        }
        if Button::new(t!("添加模型服务"))
            .icon(Icon::Plus)
            .size(ControlSize::Small)
            .show(ui)
            .clicked()
        {
            self.provider_open = true;
        }
        ui.add_space(8.0);
        let configs = self.llm_configs.clone();
        for config in &configs {
            let enabled_count = config.models.iter().filter(|model| model.enabled).count();
            let mut delete_request = None;
            let mut toggles: Vec<(String, bool)> = Vec::new();
            Card::new()
                .title(config.name.as_str())
                .subtitle(config.id.as_str())
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if !config.provider.is_empty() {
                            Badge::new(config.provider.as_str())
                                .tone(Tone::Accent)
                                .show(ui);
                        }
                        Badge::new(format!("{enabled_count} 个可用模型")).show(ui);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if IconButton::new(Icon::Trash, t!("删除服务"))
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                delete_request = Some(config.id.clone());
                            }
                        });
                    });
                    if !config.base_url.is_empty() {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(config.base_url.as_str())
                                .size(11.0)
                                .color(theme.palette.label_quaternary),
                        );
                    }
                    if self.provider_delete.as_deref() == Some(config.id.as_str()) {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("删除该模型服务？会话历史不受影响。")
                                    .size(11.0)
                                    .color(theme.palette.label_secondary),
                            );
                            if Button::new(t!("取消"))
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                self.provider_delete = None;
                            }
                            if Button::danger(t!("删除"))
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                self.delete_provider(config.id.clone());
                            }
                        });
                    }
                    ui.add_space(6.0);
                    for model in &config.models {
                        let busy = self.model_busy.contains(&model.name);
                        let mut enabled = model.enabled;
                        ui.horizontal(|ui| {
                            if Switch::new(&mut enabled, model.name.as_str())
                                .enabled(!busy)
                                .show(ui)
                                .changed()
                            {
                                toggles.push((model.name.clone(), enabled));
                            }
                            if busy {
                                Spinner::new().show(ui);
                            }
                        });
                    }
                });
            ui.add_space(10.0);
            if let Some(id) = delete_request {
                self.provider_delete = Some(id);
            }
            for (name, enabled) in toggles {
                self.toggle_model(config.id.clone(), name, enabled);
            }
        }
    }

    fn toggle_model(&mut self, config_id: String, model: String, enabled: bool) {
        self.model_busy.insert(model.clone());
        if !self.network {
            if let Some(config) = self
                .llm_configs
                .iter_mut()
                .find(|config| config.id == config_id)
            {
                if let Some(item) = config.models.iter_mut().find(|item| item.name == model) {
                    item.enabled = enabled;
                }
            }
            self.model_busy.remove(&model);
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = api.toggle_model(&config_id, &model, enabled);
            let message = match result {
                Ok(()) => Loaded::Settings {
                    configs: api.llm_configs().unwrap_or_default(),
                },
                Err(error) => Loaded::SettingsFailed { error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn delete_provider(&mut self, id: String) {
        self.provider_delete = None;
        if !self.network {
            self.llm_configs.retain(|config| config.id != id);
            self.toasts.success(&self.ctx, "已删除模型服务（演示数据）");
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.delete_llm_config(&id) {
                Ok(()) => Loaded::Settings {
                    configs: api.llm_configs().unwrap_or_default(),
                },
                Err(error) => Loaded::SettingsFailed { error },
            };
            let _ = tx.send(message);
            ctx.request_repaint();
        });
    }

    fn provider_dialog_ui(&mut self, ctx: &Context) {
        if !self.provider_open {
            return;
        }
        let ctx = ctx.clone();
        let mut open = self.provider_open;
        let mut create = false;
        let mut cancel = false;
        let (provider, name, base_url, api_key) = &mut self.provider_form;
        danmo_ui::widgets::Dialog::new("native-new-provider", "添加模型服务")
            .width(460.0)
            .show(&ctx, &mut open, |ui| {
                let providers = [
                    ("openai".to_owned(), "OpenAI 兼容"),
                    ("anthropic".to_owned(), "Anthropic"),
                ];
                Select::new("native-provider-kind", provider, &providers)
                    .width(200.0)
                    .show(ui);
                ui.add_space(6.0);
                TextInput::new(name)
                    .label(t!("名称"))
                    .hint("例如 DeepSeek")
                    .show(ui);
                ui.add_space(6.0);
                TextInput::new(base_url)
                    .label("Base URL")
                    .hint("https://api.example.com/v1")
                    .show(ui);
                ui.add_space(6.0);
                TextInput::new(api_key)
                    .label("API Key")
                    .hint("仅保存在后端配置")
                    .show(ui);
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if Button::new(t!("取消")).show(ui).clicked() {
                        cancel = true;
                    }
                    if Button::primary(t!("创建"))
                        .enabled(!name.trim().is_empty())
                        .show(ui)
                        .clicked()
                    {
                        create = true;
                    }
                });
            });
        if cancel || !open {
            self.provider_open = false;
        } else if create {
            let (provider, name, base_url, api_key) = self.provider_form.clone();
            let edit_id = self.provider_edit.take();
            self.provider_open = false;
            if !self.network {
                self.llm_configs.push(LLMConfigDto {
                    id: format!("llm-demo-{}", self.llm_configs.len() + 1),
                    provider,
                    name,
                    base_url,
                    models: Vec::new(),
                    ..Default::default()
                });
                self.toasts.success(&self.ctx, "已添加模型服务（演示数据）");
                return;
            }
            let api = self.api.clone();
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                let result = match edit_id {
                    Some(id) => api.update_llm_config(&id, &provider, &name, &base_url, &api_key),
                    None => api
                        .create_llm_config(&provider, &name, &base_url, &api_key)
                        .map(|_| ()),
                };
                let message = match result {
                    Ok(()) => Loaded::Settings {
                        configs: api.llm_configs().unwrap_or_default(),
                    },
                    Err(error) => Loaded::SettingsFailed { error },
                };
                let _ = tx.send(message);
                ctx.request_repaint();
            });
        }
    }

    fn settings_agents(&self, ui: &mut egui::Ui, theme: &Theme) {
        if self.agents.is_empty() {
            EmptyState::new(Icon::Sparkles, t!("还没有 Agent"))
                .description(t!("启动后端后刷新，或在 Web 中创建专家。"))
                .show(ui);
            return;
        }
        let primaries: Vec<&AgentDto> = self
            .agents
            .iter()
            .filter(|agent| agent.mode != "subagent")
            .collect();
        let experts: Vec<&AgentDto> = self
            .agents
            .iter()
            .filter(|agent| agent.mode == "subagent")
            .collect();
        if !primaries.is_empty() {
            ui.label(
                RichText::new("主 Agent")
                    .size(12.0)
                    .color(theme.palette.label_tertiary),
            );
            ui.add_space(6.0);
            for agent in &primaries {
                settings_agent_row(ui, theme, agent);
            }
            ui.add_space(10.0);
        }
        if !experts.is_empty() {
            ui.label(
                RichText::new("专家（子 Agent）")
                    .size(12.0)
                    .color(theme.palette.label_tertiary),
            );
            ui.add_space(6.0);
            for agent in &experts {
                settings_agent_row(ui, theme, agent);
            }
        }
    }

    fn settings_general(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(t!("语言"))
                    .size(12.0)
                    .color(theme.palette.label_secondary),
            );
            let mut locale = crate::i18n::locale();
            let options = [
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
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("主题")
                    .size(12.0)
                    .color(theme.palette.label_secondary),
            );
            let mut preset = self.preset;
            let options: Vec<(ThemePreset, &str)> = ThemePreset::ALL
                .iter()
                .map(|preset| (*preset, preset.label()))
                .collect();
            let changed = Select::new("native-settings-theme", &mut preset, &options)
                .width(160.0)
                .show(ui)
                .changed();
            if changed {
                self.set_preset(preset);
            }
        });
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(theme.palette.surface_inset)
            .corner_radius(egui::CornerRadius::same(theme.radius.card))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                inspector_kv(ui, t!("后端"), self.api.base());
                inspector_kv(
                    ui,
                    "连接",
                    if !self.network {
                        "演示数据"
                    } else if self.stream_alive {
                        "SSE 已连接"
                    } else {
                        "未连接"
                    },
                );
                inspector_kv(ui, t!("版本"), env!("CARGO_PKG_VERSION"));
                inspector_kv(ui, t!("会话"), &self.sessions.len().to_string());
                inspector_kv(ui, t!("项目"), &self.projects.len().to_string());
                inspector_kv(ui, t!("模型"), &self.models.len().to_string());
            });
        ui.add_space(10.0);
        inspector_callout(
            ui,
            Tone::Accent,
            "只读切片",
            "设置页目前只展示现有配置；写入与 OAuth 仍走 Web 设置，引擎未改动。",
        );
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
            self.toasts.success(&self.ctx, "已取消运行（演示数据）");
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.cancel_turn(&id, &turn_id) {
                Ok(()) => Loaded::Toast {
                    success: true,
                    message: "已取消运行".to_owned(),
                },
                Err(error) => Loaded::Toast {
                    success: false,
                    message: error,
                },
            };
            let _ = tx.send(message);
            if let (Ok(turns), Ok(pending)) = (api.turns(&id), api.pending(&id)) {
                let _ = tx.send(Loaded::Session { id, turns, pending });
            }
            ctx.request_repaint();
        });
        self.turn_busy = false;
        self.refresh_sessions();
    }

    fn resume_turn(&mut self, turn_id: String) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        if self.turn_busy {
            return;
        }
        self.turn_busy = true;
        if !self.network {
            self.turn_busy = false;
            self.toasts.success(&self.ctx, "已继续运行（演示数据）");
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let message = match api.resume_turn(&id, &turn_id) {
                Ok(()) => Loaded::Toast {
                    success: true,
                    message: "已继续运行".to_owned(),
                },
                Err(error) => Loaded::Toast {
                    success: false,
                    message: error,
                },
            };
            let _ = tx.send(message);
            if let (Ok(turns), Ok(pending)) = (api.turns(&id), api.pending(&id)) {
                let _ = tx.send(Loaded::Session { id, turns, pending });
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
            Badge::new(format!(
                "{} 条记忆",
                self.memories.value().map(|items| items.len()).unwrap_or(0)
            ))
            .show(ui);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if IconButton::new(Icon::Refresh, "刷新记忆")
                    .size(ControlSize::Small)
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
                        .corner_radius(egui::CornerRadius::same(theme.radius.button))
                        .inner_margin(Margin::symmetric(10, 8))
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
                                        .size(12.0)
                                        .color(theme.palette.label_primary),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if IconButton::new(Icon::Trash, "删除记忆")
                                        .size(ControlSize::Small)
                                        .show(ui)
                                        .clicked()
                                    {
                                        self.memory_confirm = Some(memory.id.clone());
                                    }
                                });
                            });
                            ui.label(
                                RichText::new(truncate(memory.content.as_str(), 220))
                                    .size(11.0)
                                    .color(theme.palette.label_secondary),
                            );
                            if self.memory_confirm.as_deref() == Some(memory.id.as_str()) {
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("删除这条记忆？")
                                            .size(11.0)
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
                    format!("已删除记忆「{}」（演示数据）", memory.key),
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
                        message: format!("已删除记忆「{}」", memory.key),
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
                        message: format!("已删除行 {key}"),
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
            self.toasts.success(&self.ctx, "已删除行（演示数据）");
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
        danmo_ui::widgets::Dialog::new("native-table-row-editor", "表格行")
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
                ui.horizontal(|ui| {
                    if Button::new(t!("取消")).show(ui).clicked() {
                        cancel = true;
                    }
                    if Button::primary(t!("保存"))
                        .enabled(!key.trim().is_empty())
                        .show(ui)
                        .clicked()
                    {
                        save = true;
                    }
                });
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
                                    message: format!("已保存行 {key}"),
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
                        self.toasts.success(&self.ctx, "已保存行（演示数据）");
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
        ui.horizontal(|ui| {
            if let Some(table) = &self.table_selected {
                if IconButton::new(Icon::ChevronLeft, t!("返回表格列表"))
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    back = true;
                }
                Badge::new(table.table.as_str()).tone(Tone::Accent).show(ui);
            } else {
                Badge::new(format!(
                    "{} 张表",
                    self.tables.value().map(|items| items.len()).unwrap_or(0)
                ))
                .show(ui);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if IconButton::new(Icon::Refresh, "刷新表格")
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    refresh = true;
                }
            });
        });
        ui.add_space(6.0);
        if back {
            self.table_selected = None;
            self.table_rows.reset();
        }
        if refresh {
            self.tables.reset();
            self.table_rows.reset();
            self.load_tables();
        }
        if self.table_selected.is_some() {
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
            if Button::new(t!("新建行"))
                .icon(Icon::Plus)
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                if let Some(table) = self.table_selected.clone() {
                    self.row_editor = Some((table, String::new(), "{}".to_owned()));
                }
            }
            ui.add_space(6.0);
            if rows.is_empty() {
                EmptyState::new(Icon::Grid, t!("这张表还没有行")).show(ui);
                return;
            }
            ScrollArea::vertical()
                .id_salt("native-table-rows")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for row in &rows {
                        egui::Frame::new()
                            .fill(theme.palette.surface_inset)
                            .corner_radius(egui::CornerRadius::same(theme.radius.button))
                            .inner_margin(Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(row.key.as_str())
                                            .size(12.0)
                                            .color(theme.palette.label_primary),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if IconButton::new(Icon::Trash, t!("删除行"))
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                        {
                                            if let Some(table) = self.table_selected.clone() {
                                                self.row_delete = Some((table, row.key.clone()));
                                            }
                                        }
                                        if IconButton::new(Icon::Code, t!("编辑行"))
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                        {
                                            if let Some(table) = self.table_selected.clone() {
                                                self.row_editor = Some((
                                                    table,
                                                    row.key.clone(),
                                                    serde_json::to_string_pretty(&row.data)
                                                        .unwrap_or_default(),
                                                ));
                                            }
                                        }
                                    });
                                });
                                if self
                                    .row_delete
                                    .as_ref()
                                    .is_some_and(|(_, key)| key == &row.key)
                                {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("删除该行？")
                                                .size(11.0)
                                                .color(theme.palette.label_secondary),
                                        );
                                        if Button::new(t!("取消"))
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.row_delete = None;
                                        }
                                        if Button::danger(t!("删除"))
                                            .size(ControlSize::Small)
                                            .show(ui)
                                            .clicked()
                                        {
                                            if let Some((table, key)) = self.row_delete.take() {
                                                self.delete_table_row(table, key);
                                            }
                                        }
                                    });
                                }
                                let pretty =
                                    serde_json::to_string_pretty(&row.data).unwrap_or_default();
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(truncate(pretty.as_str(), 400))
                                            .font(theme.font_id(TextRole::MonoSmall))
                                            .color(theme.palette.label_secondary),
                                    )
                                    .selectable(true)
                                    .wrap(),
                                );
                            });
                        ui.add_space(6.0);
                    }
                });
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
        let mut open: Option<TableInfoDto> = None;
        ScrollArea::vertical()
            .id_salt("native-table-list")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for table in &tables {
                    let response = egui::Frame::new()
                        .fill(theme.palette.surface_inset)
                        .corner_radius(egui::CornerRadius::same(theme.radius.button))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(table.table.as_str())
                                        .size(12.0)
                                        .color(theme.palette.label_primary),
                                );
                                Badge::new(table.scope.as_str()).bordered(false).show(ui);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    Badge::new(format!("{} 行", table.count))
                                        .tone(Tone::Accent)
                                        .show(ui);
                                });
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    if response.clicked() {
                        open = Some(table.clone());
                    }
                    ui.add_space(6.0);
                }
            });
        if let Some(table) = open {
            self.table_selected = Some(table);
            self.table_rows.reset();
            self.load_tables();
        }
    }

    fn terminal_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        let Some(project) = self.current_project() else {
            Notice::info(t!("终端需要项目"))
                .body(t!("当前会话没有关联项目。"))
                .show(ui);
            return;
        };
        if self.network {
            if !self.terminal.connected && self.terminal.idle() {
                let base = self
                    .api
                    .base()
                    .replace("https://", "wss://")
                    .replace("http://", "ws://");
                self.terminal.connect(format!(
                    "{base}/projects/{project}/terminal?cols=120&rows=32"
                ));
                self.terminal.resize(120, 32);
            }
            self.terminal.poll();
        } else if !self.terminal_demo_seeded {
            self.terminal_demo_seeded = true;
            self.terminal
                .feed("$ cargo test --workspace\r\n\x1b[32mtest result: ok\x1b[0m\r\n$ ");
        }
        let mut reconnect = false;
        let mut clear = false;
        ui.horizontal(|ui| {
            Badge::new(if self.terminal.connected {
                "已连接"
            } else {
                "未连接"
            })
            .tone(if self.terminal.connected {
                Tone::Success
            } else {
                Tone::Neutral
            })
            .bordered(false)
            .show(ui);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if Button::new(t!("清屏"))
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    clear = true;
                }
                if Button::new(t!("重连"))
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    reconnect = true;
                }
            });
        });
        if clear {
            self.terminal.clear();
        }
        if reconnect {
            self.terminal.disconnect();
        }
        ui.add_space(6.0);
        let lines = self.terminal.visible_lines();
        ScrollArea::vertical()
            .id_salt("native-terminal")
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &lines {
                    let mut job = egui::text::LayoutJob::default();
                    for span in &line.spans {
                        job.append(
                            span.text.as_str(),
                            0.0,
                            egui::TextFormat {
                                font_id: theme.font_id(TextRole::MonoSmall),
                                color: ansi_color(span.color, theme),
                                ..Default::default()
                            },
                        );
                    }
                    if line.spans.is_empty() {
                        job.append(
                            " ",
                            0.0,
                            egui::TextFormat {
                                font_id: theme.font_id(TextRole::MonoSmall),
                                ..Default::default()
                            },
                        );
                    }
                    ui.add(egui::Label::new(job).selectable(true));
                }
            });
        ui.add_space(6.0);
        let mut submit = false;
        ui.horizontal(|ui| {
            let response = TextInput::new(&mut self.terminal.input)
                .hint("输入命令，Enter 发送")
                .show(ui);
            if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                submit = true;
            }
            if Button::primary(t!("发送"))
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                submit = true;
            }
        });
        if submit {
            let input = std::mem::take(&mut self.terminal.input);
            self.terminal.send_input(&format!("{input}\r"));
        }
    }

    fn trajectory_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) {
        TextInput::new(&mut self.traj_filter)
            .hint("过滤轨迹")
            .icon(Icon::Search)
            .accessible_name("过滤轨迹")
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
            let mut rect = egui::Rect::NOTHING;
            egui::ScrollArea::horizontal()
                .id_salt("native-traj-gantt")
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let (r, _) =
                        ui.allocate_exact_size(egui::Vec2::new(width, 26.0), egui::Sense::hover());
                    rect = r;
                    ui.painter().rect_filled(
                        rect,
                        egui::CornerRadius::same(4),
                        theme.palette.surface_inset,
                    );
                    for (index, group) in groups.iter().enumerate() {
                        if group.start_ms == i64::MAX {
                            continue;
                        }
                        let x0 = rect.left()
                            + ((group.start_ms - start) as f32 / total as f32) * rect.width();
                        let x1 = rect.left()
                            + ((group.end_ms - start) as f32 / total as f32) * rect.width();
                        let bar = egui::Rect::from_min_max(
                            egui::Pos2::new(x0, rect.top() + 5.0),
                            egui::Pos2::new(x1.max(x0 + 3.0), rect.bottom() - 5.0),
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
                        ui.painter()
                            .rect_filled(bar, egui::CornerRadius::same(2), color);
                        let seconds = (group.end_ms - group.start_ms).max(0) / 1000;
                        let clicked = response.clicked();
                        response.on_hover_text(format!(
                            "{} · {}s · {} 行",
                            group.turn_id,
                            seconds,
                            group.rows.len()
                        ));
                        if clicked {
                            self.drill_stack.push(group.turn_id.clone());
                        }
                    }
                });
            let _ = rect;
            ui.add_space(6.0);
        }

        ui.horizontal(|ui| {
            Badge::new(format!("{row_count} 行")).show(ui);
            if self.traj_fold_tools {
                Badge::new("工具已折叠").bordered(false).show(ui);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if self.traj_fold_tools {
                    "显示工具"
                } else {
                    "折叠工具"
                };
                if Button::new(label)
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    self.traj_fold_tools = !self.traj_fold_tools;
                }
                if IconButton::new(Icon::Plus, "放大甘特")
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    self.traj_zoom = (self.traj_zoom * 1.5).min(12.0);
                }
                if IconButton::new(Icon::Minus, "缩小甘特")
                    .size(ControlSize::Small)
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
                        Badge::new(format!("回合 {}", index + 1))
                            .tone(Tone::Accent)
                            .bordered(false)
                            .show(ui);
                        if !status.is_empty() {
                            Badge::new(status.as_str())
                                .tone(status_tone(&status))
                                .show(ui);
                        }
                        if group.tools > 0 {
                            Badge::new(format!("{} 工具", group.tools))
                                .bordered(false)
                                .show(ui);
                        }
                        if !goal.is_empty() {
                            ui.label(
                                RichText::new(truncate(goal.as_str(), 48))
                                    .size(12.0)
                                    .color(theme.palette.label_secondary),
                            );
                        }
                    });
                    ui.add_space(4.0);
                    for row in &group.rows {
                        render_traj_row(ui, theme, row, &mut self.traj_expanded);
                    }
                    ui.add_space(10.0);
                }
            });
    }

    fn changes_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) -> Option<ChangesUiAction> {
        if let Some((path, staged)) = &self.diff_target {
            let mut back = false;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(path.as_str())
                        .size(12.0)
                        .color(theme.palette.label_secondary),
                );
                if *staged {
                    Badge::new("已暂存").show(ui);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if IconButton::new(Icon::ChevronLeft, "返回变更列表")
                        .size(ControlSize::Small)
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
                ScrollArea::vertical()
                    .id_salt("native-git-diff")
                    .auto_shrink([false, false])
                    .show(ui, |ui| render_patch(ui, theme, diff));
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
                if IconButton::new(Icon::Refresh, "刷新变更")
                    .size(ControlSize::Small)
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
            EmptyState::new(Icon::Check, "工作区干净").show(ui);
            return None;
        }

        let mut clicked = None;
        ScrollArea::vertical()
            .id_salt("native-git-changes")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for change in &changes.changes {
                    let tone = git_status_tone(&change.status);
                    let trailing = if change.staged { "已暂存" } else { "" };
                    let mut staged = change.staged;
                    let mut stage_request = None;
                    ui.horizontal(|ui| {
                        if Checkbox::new(&mut staged, "").show(ui).changed() {
                            stage_request = Some((change.file.clone(), staged));
                        }
                        if ListRow::new(change.file.as_str())
                            .icon(Icon::FileText)
                            .badge(change.status.as_str(), tone)
                            .trailing(trailing)
                            .show(ui)
                            .clicked()
                        {
                            clicked = Some(ChangesUiAction::Open {
                                path: change.file.clone(),
                                staged: change.staged,
                            });
                        }
                    });
                    if let Some((path, staged)) = stage_request {
                        clicked = Some(ChangesUiAction::Stage { path, staged });
                    }
                }
            });
        if let Some(project) = self.current_project() {
            let api = self.api.clone();
            let ctx = self.ctx.clone();
            self.git_remotes
                .ensure(&ctx, move || api.git_remotes(&project));
            let api = self.api.clone();
            let ctx = self.ctx.clone();
            self.git_creds.ensure(&ctx, move || api.git_credentials());
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("远程")
                    .size(12.0)
                    .color(theme.palette.label_tertiary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if Button::new("添加远程")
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
                    RichText::new(truncate(remote.fetch_url.as_str(), 40))
                        .size(11.0)
                        .color(theme.palette.label_quaternary),
                );
            });
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("凭据")
                    .size(12.0)
                    .color(theme.palette.label_tertiary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if Button::new("添加凭据")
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
                        .size(11.0)
                        .color(theme.palette.label_secondary),
                );
                Badge::new(if cred.has_token {
                    "已存 token"
                } else {
                    "无 token"
                })
                .bordered(false)
                .show(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if IconButton::new(Icon::Trash, "删除凭据")
                        .size(ControlSize::Small)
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
                        RichText::new("删除该凭据？")
                            .size(11.0)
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
                                        message: "已删除凭据".to_owned(),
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
                            self.toasts.success(&self.ctx, "已删除凭据（演示数据）");
                        }
                    }
                });
            }
        }
        self.remote_dialog(ui);
        self.cred_dialog(ui);
        if self.commit_open {
            let mut open = self.commit_open;
            let mut commit = false;
            let mut cancel = false;
            danmo_ui::widgets::Dialog::new("native-git-commit", "提交变更")
                .width(440.0)
                .show(&ui.ctx().clone(), &mut open, |ui| {
                    TextInput::new(&mut self.commit_message)
                        .label(t!("提交信息"))
                        .multiline(3)
                        .show(ui);
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if Button::new(t!("取消")).show(ui).clicked() {
                            cancel = true;
                        }
                        if Button::primary(t!("提交"))
                            .enabled(!self.commit_message.trim().is_empty())
                            .show(ui)
                            .clicked()
                        {
                            commit = true;
                        }
                    });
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
        danmo_ui::widgets::Dialog::new("native-git-remote", "添加远程")
            .width(440.0)
            .show(&ctx, &mut open, |ui| {
                TextInput::new(name).label("名称").hint("origin").show(ui);
                ui.add_space(6.0);
                TextInput::new(url)
                    .label("URL")
                    .hint("https://github.com/org/repo.git")
                    .show(ui);
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if Button::new(t!("取消")).show(ui).clicked() {
                        cancel = true;
                    }
                    if Button::primary(t!("保存"))
                        .enabled(!name.trim().is_empty() && !url.trim().is_empty())
                        .show(ui)
                        .clicked()
                    {
                        save = true;
                    }
                });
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
                    self.toasts.success(&self.ctx, "已添加远程（演示数据）");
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
        danmo_ui::widgets::Dialog::new("native-git-cred", "添加凭据")
            .width(440.0)
            .show(&ctx, &mut open, |ui| {
                TextInput::new(host)
                    .label("Host")
                    .hint("github.com")
                    .show(ui);
                ui.add_space(6.0);
                TextInput::new(username).label("用户名").show(ui);
                ui.add_space(6.0);
                TextInput::new(token).label("Token").show(ui);
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if Button::new(t!("取消")).show(ui).clicked() {
                        cancel = true;
                    }
                    if Button::primary(t!("保存"))
                        .enabled(!host.trim().is_empty() && !token.trim().is_empty())
                        .show(ui)
                        .clicked()
                    {
                        save = true;
                    }
                });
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
                                message: "已保存凭据".to_owned(),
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
                    self.toasts.success(&self.ctx, "已保存凭据（演示数据）");
                }
            }
        }
    }

    fn file_panel(&mut self, ui: &mut egui::Ui, theme: &Theme) -> Option<FileUiAction> {
        if let Some(selected) = self.file_selected.clone() {
            let mut back = false;
            ui.horizontal(|ui| {
                if IconButton::new(Icon::ChevronLeft, t!("返回文件列表"))
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    back = true;
                }
                ui.label(
                    RichText::new(selected.as_str())
                        .size(12.0)
                        .color(theme.palette.label_secondary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !matches!(self.file_preview, Some(FilePreview::Binary))
                        && IconButton::new(Icon::Code, "编辑文件")
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                    {
                        self.file_edit = Some((selected.clone(), self.file_raw.clone()));
                    }
                });
            });
            if back {
                self.file_edit = None;
                return Some(FileUiAction::Back);
            }
            ui.add_space(8.0);
            if let Some((path, content)) = self.file_edit.as_mut() {
                if path == &selected {
                    TextInput::new(content)
                        .label(t!("内容"))
                        .multiline(16)
                        .show(ui);
                    ui.add_space(8.0);
                    let mut save = false;
                    let mut cancel = false;
                    ui.horizontal(|ui| {
                        if Button::new(t!("取消")).show(ui).clicked() {
                            cancel = true;
                        }
                        if Button::primary(t!("保存")).show(ui).clicked() {
                            save = true;
                        }
                    });
                    if cancel {
                        self.file_edit = None;
                    } else if save {
                        let (path, content) = self.file_edit.take().unwrap();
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
                                            message: format!("已保存 {path}"),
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
                                self.file_preview = Some(file_preview(&FileContentDto {
                                    content,
                                    path: path.clone(),
                                    ..Default::default()
                                }));
                                self.toasts.success(&self.ctx, "已保存（演示数据）");
                            }
                        }
                    }
                    return None;
                }
            }
            if self.files_loading {
                Skeleton::new(ui.available_width(), 14.0).show(ui);
                return None;
            }
            if let Some(error) = &self.files_error {
                Notice::danger(t!("读取文件失败"))
                    .body(error.as_str())
                    .show(ui);
                return None;
            }
            ScrollArea::vertical()
                .id_salt("native-file-preview")
                .auto_shrink([false, false])
                .show(ui, |ui| match &mut self.file_preview {
                    Some(FilePreview::Markdown(markdown)) => markdown.show(ui),
                    Some(FilePreview::Code(code)) => code.show(ui),
                    Some(FilePreview::Text(text)) => {
                        ui.label(
                            RichText::new(text.as_str())
                                .size(12.0)
                                .color(theme.palette.label_secondary),
                        );
                    }
                    Some(FilePreview::Binary) => {
                        Notice::warning(t!("二进制文件"))
                            .body(t!("当前只预览文本与 Markdown 文件。"))
                            .show(ui);
                    }
                    None => {
                        Skeleton::new(ui.available_width(), 14.0).show(ui);
                    }
                });
            return None;
        }

        let mut header_action = None;
        ui.horizontal(|ui| {
            let path = if self.files_path.is_empty() {
                "/"
            } else {
                self.files_path.as_str()
            };
            ui.label(
                RichText::new(path)
                    .size(12.0)
                    .color(theme.palette.label_secondary),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if IconButton::new(Icon::Refresh, "刷新文件")
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    header_action = Some(FileUiAction::Refresh);
                }
                if !self.files_path.is_empty()
                    && IconButton::new(Icon::ChevronUp, "上一级")
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                {
                    header_action = Some(FileUiAction::Up);
                }
            });
        });
        if header_action.is_some() {
            return header_action;
        }
        ui.add_space(6.0);

        if let Some(error) = &self.files_error {
            Notice::danger(t!("读取目录失败"))
                .body(error.as_str())
                .show(ui);
            return None;
        }
        if self.files_loading {
            for _ in 0..6 {
                Skeleton::text().show(ui);
                ui.add_space(6.0);
            }
            return None;
        }
        if self.files.is_empty() {
            EmptyState::new(Icon::Folder, t!("目录为空")).show(ui);
            return None;
        }

        let mut clicked = None;
        ScrollArea::vertical()
            .id_salt("native-file-list")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for node in &self.files {
                    let icon = if node.is_dir {
                        Icon::Folder
                    } else {
                        Icon::FileText
                    };
                    let trailing = if node.is_dir {
                        String::new()
                    } else {
                        human_size(node.size)
                    };
                    if ListRow::new(node.name.as_str())
                        .icon(icon)
                        .trailing(trailing.as_str())
                        .show(ui)
                        .clicked()
                    {
                        clicked = Some(if node.is_dir {
                            FileUiAction::OpenDir(node.path.clone())
                        } else {
                            FileUiAction::OpenFile(node.path.clone())
                        });
                    }
                }
            });
        clicked
    }

    fn plan_panel(
        &self,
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
        let mut prefill = None;
        ScrollArea::vertical()
            .id_salt("native-plan-panel")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                if !plan.name.is_empty() {
                    ui.label(
                        RichText::new(plan.name.as_str())
                            .size(17.0)
                            .strong()
                            .color(theme.palette.label_primary),
                    );
                    ui.add_space(2.0);
                }
                if !plan.overview.is_empty() {
                    ui.label(
                        RichText::new(plan.overview.as_str())
                            .size(12.0)
                            .color(theme.palette.label_tertiary),
                    );
                    ui.add_space(6.0);
                }

                let completed = plan
                    .todos
                    .iter()
                    .filter(|todo| todo.status == "completed")
                    .count();
                let running = plan
                    .todos
                    .iter()
                    .filter(|todo| todo.status == "in_progress")
                    .count();
                ui.horizontal_wrapped(|ui| {
                    Badge::new(format!("{completed}/{} 完成", plan.todos.len()))
                        .tone(Tone::Success)
                        .show(ui);
                    if running > 0 {
                        Badge::new(format!("{running} 进行中"))
                            .tone(Tone::Accent)
                            .show(ui);
                    }
                });
                ui.add_space(8.0);

                if !plan.plan.is_empty() {
                    let mut markdown = MarkdownView::new(plan.plan.clone()).selectable(true);
                    markdown.show(ui);
                    ui.add_space(8.0);
                }

                for todo in &plan.todos {
                    ui.horizontal_wrapped(|ui| {
                        Badge::new(todo_label(&todo.status))
                            .tone(todo_tone(&todo.status))
                            .show(ui);
                        ui.label(
                            RichText::new(todo.content.as_str())
                                .size(12.0)
                                .color(theme.palette.label_secondary),
                        );
                    });
                    ui.add_space(4.0);
                }

                ui.add_space(10.0);
                if Button::primary("填入输入框")
                    .icon(Icon::Copy)
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    prefill = Some(plan_prefill(plan));
                }
            });
        prefill
    }

    fn approval_card(
        &self,
        ui: &mut egui::Ui,
        theme: &Theme,
        event: &EventDto,
        actions: &mut Vec<UiAction>,
    ) {
        let id = payload_str(event, "approvalId");
        if id.is_empty() {
            Notice::warning(t!("审批请求缺少 id")).show(ui);
            return;
        }
        let tool = payload_str(event, "tool");
        let description = payload_str(event, "description");
        let reason = payload_str(event, "reason");
        let domain = payload_str(event, "domain");
        let scopes = payload_strings(event, "scopeOptions");
        if self.decided_approvals.contains(&id) {
            Notice::success("审批已处理")
                .body(if description.is_empty() {
                    tool.as_str()
                } else {
                    description.as_str()
                })
                .show(ui);
            return;
        }
        let busy = self.busy_actions.contains(&id);
        egui::Frame::new()
            .fill(theme.palette.warning_surface)
            .stroke(Stroke::new(1.0, theme.palette.warning_border))
            .corner_radius(egui::CornerRadius::same(theme.radius.control))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("需要审批")
                            .size(13.0)
                            .strong()
                            .color(theme.palette.warning),
                    );
                    if !tool.is_empty() {
                        Badge::new(tool.as_str()).tone(Tone::Warning).show(ui);
                    }
                    if !domain.is_empty() {
                        Badge::new(domain.as_str()).show(ui);
                    }
                });
                if !description.is_empty() {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(description.as_str())
                            .size(12.0)
                            .color(theme.palette.label_secondary),
                    );
                }
                if !reason.is_empty() {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(reason.as_str())
                            .size(11.0)
                            .color(theme.palette.label_tertiary),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let allow_once =
                        scopes.is_empty() || scopes.iter().any(|scope| scope == "once");
                    if allow_once
                        && Button::primary("允许一次")
                            .icon(Icon::Check)
                            .size(ControlSize::Small)
                            .enabled(!busy)
                            .show(ui)
                            .clicked()
                    {
                        actions.push(UiAction::Approval {
                            id: id.clone(),
                            approved: true,
                            scope: "once".to_owned(),
                        });
                    }
                    if scopes.iter().any(|scope| scope == "session")
                        && Button::new("本会话允许")
                            .size(ControlSize::Small)
                            .enabled(!busy)
                            .show(ui)
                            .clicked()
                    {
                        actions.push(UiAction::Approval {
                            id: id.clone(),
                            approved: true,
                            scope: "session".to_owned(),
                        });
                    }
                    if Button::danger("拒绝")
                        .size(ControlSize::Small)
                        .enabled(!busy)
                        .show(ui)
                        .clicked()
                    {
                        actions.push(UiAction::Approval {
                            id: id.clone(),
                            approved: false,
                            scope: "once".to_owned(),
                        });
                    }
                    if busy {
                        Spinner::new().show(ui);
                    }
                });
            });
    }

    fn ask_card(
        &self,
        ui: &mut egui::Ui,
        theme: &Theme,
        event: &EventDto,
        actions: &mut Vec<UiAction>,
    ) {
        let mut id = payload_str(event, "askId");
        if id.is_empty() {
            id = payload_str(event, "callId");
        }
        if id.is_empty() {
            id = format!("ask-{}", event.seq);
        }
        let question = {
            let value = payload_str(event, "question");
            if value.is_empty() {
                payload_text(&event.payload).unwrap_or_else(|| "需要确认".to_owned())
            } else {
                value
            }
        };
        let options = payload_strings(event, "options");
        let default_option = payload_str(event, "defaultOption");
        let labels = payload_form_labels(event);
        if self.answered_asks.contains(&id) {
            let answer = self.answers.get(&id).cloned().unwrap_or_default();
            Notice::success("已回答")
                .body(if answer.is_empty() {
                    question.as_str()
                } else {
                    answer.as_str()
                })
                .show(ui);
            return;
        }
        let busy = self.busy_actions.contains(&id);
        let draft_id = ui.make_persistent_id(("native-ask", id.as_str()));
        egui::Frame::new()
            .fill(theme.palette.accent_surface)
            .stroke(Stroke::new(1.0, theme.palette.accent_border))
            .corner_radius(egui::CornerRadius::same(theme.radius.control))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(question.as_str())
                        .size(13.0)
                        .color(theme.palette.label_primary),
                );
                if !labels.is_empty() {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(format!(
                            "表单：{}；按 `字段: 值` 逐行回答",
                            labels.join(" / ")
                        ))
                        .size(11.0)
                        .color(theme.palette.label_tertiary),
                    );
                }
                if !options.is_empty() {
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        for option in &options {
                            let button = if *option == default_option {
                                Button::primary(option.as_str())
                            } else {
                                Button::new(option.as_str())
                            };
                            if button
                                .size(ControlSize::Small)
                                .enabled(!busy)
                                .show(ui)
                                .clicked()
                            {
                                actions.push(UiAction::Ask {
                                    id: id.clone(),
                                    answer: option.clone(),
                                });
                            }
                        }
                    });
                }
                ui.add_space(8.0);
                let mut draft = ui
                    .data(|data| data.get_temp::<String>(draft_id))
                    .unwrap_or_default();
                ui.horizontal(|ui| {
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut draft)
                            .id(draft_id)
                            .desired_width(300.0)
                            .hint_text("输入回答")
                            .text_color(theme.palette.label_primary),
                    );
                    if !busy
                        && Button::primary("发送回答")
                            .size(ControlSize::Small)
                            .enabled(!draft.trim().is_empty())
                            .show(ui)
                            .clicked()
                    {
                        actions.push(UiAction::Ask {
                            id: id.clone(),
                            answer: draft.trim().to_owned(),
                        });
                    }
                    if edit.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter))
                        && !draft.trim().is_empty()
                    {
                        actions.push(UiAction::Ask {
                            id: id.clone(),
                            answer: draft.trim().to_owned(),
                        });
                    }
                    if busy {
                        Spinner::new().show(ui);
                    }
                });
                ui.data_mut(|data| data.insert_temp(draft_id, draft));
            });
    }
}

impl eframe::App for NativeApp {
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show_ui(root);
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

fn file_preview(content: &FileContentDto) -> FilePreview {
    if content.binary {
        return FilePreview::Binary;
    }
    let lower = content.path.to_ascii_lowercase();
    if lower.ends_with(".md") || lower.ends_with(".markdown") {
        FilePreview::Markdown(Box::new(
            MarkdownView::new(content.content.clone()).selectable(true),
        ))
    } else if lower.ends_with(".txt") {
        FilePreview::Text(content.content.clone())
    } else {
        FilePreview::Code(Box::new(CodeView::new(
            content.content.clone(),
            Language::from_path(&content.path),
        )))
    }
}

fn demo_files(path: &str) -> Vec<FileNodeDto> {
    match path {
        "" => vec![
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
        _ => Vec::new(),
    }
}

fn demo_file_content(path: &str) -> Option<FileContentDto> {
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
        _ => return None,
    };
    Some(FileContentDto {
        name: name.to_owned(),
        path: path.to_owned(),
        size: content.len() as i64,
        content_type: "text/plain".to_owned(),
        content: content.to_owned(),
        binary: false,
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
            (theme.palette.success, theme.palette.success_surface)
        } else if line.starts_with('-') {
            (theme.palette.danger, theme.palette.danger_surface)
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
            call_count: 6,
            max_prompt_tokens: 15_974,
            turn_count: 2,
            avg_turn_tokens: 45_724,
        },
        turns: Vec::new(),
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
            content: "后端 7801，前端 5801；原生壳通过 DQ_BACKEND_URL 指向后端。".to_owned(),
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
        },
        TableRowDto {
            scope: "project".to_owned(),
            scope_id: "proj-demo".to_owned(),
            table: table.to_owned(),
            key: "charts".to_owned(),
            data: serde_json::json!({ "status": "done", "owner": "team" }),
            updated_at: "2026-12-08T11:40:00Z".to_owned(),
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
        format!("{}个月", days / 30)
    } else if days >= 1 {
        format!("{days}天")
    } else if hours >= 1 {
        format!("{hours}小时")
    } else if minutes >= 1 {
        format!("{minutes}分钟")
    } else {
        "刚刚".to_owned()
    }
}

fn count_hunks(patch: &str) -> usize {
    patch.lines().filter(|line| line.starts_with("@@")).count()
}

fn ansi_color(code: Option<u8>, theme: &Theme) -> egui::Color32 {
    match code {
        Some(31 | 91) => theme.palette.danger,
        Some(32 | 92) => theme.palette.success,
        Some(33 | 93) => theme.palette.warning,
        Some(34 | 94) => theme.palette.accent,
        Some(36 | 96) => theme.palette.accent,
        Some(30 | 90) => theme.palette.label_tertiary,
        Some(37 | 97) => theme.palette.label_primary,
        _ => theme.palette.label_secondary,
    }
}

fn dirs_download() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_owned());
    let dir = std::path::Path::new(&home).join("Downloads");
    let _ = std::fs::create_dir_all(&dir);
    dir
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
        _ => t!("检查器"),
    }
}

fn settings_agent_row(ui: &mut egui::Ui, theme: &Theme, agent: &AgentDto) {
    egui::Frame::new()
        .fill(theme.palette.surface_inset)
        .corner_radius(egui::CornerRadius::same(theme.radius.button))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(if agent.name.is_empty() {
                        agent.id.as_str()
                    } else {
                        agent.name.as_str()
                    })
                    .size(13.0)
                    .color(theme.palette.label_primary),
                );
                Badge::new(agent.id.as_str()).bordered(false).show(ui);
                if !agent.mode.is_empty() {
                    Badge::new(agent.mode.as_str())
                        .tone(Tone::Neutral)
                        .bordered(false)
                        .show(ui);
                }
            });
            if !agent.description.is_empty() {
                ui.label(
                    RichText::new(agent.description.as_str())
                        .size(11.0)
                        .color(theme.palette.label_tertiary),
                );
            }
        });
    ui.add_space(6.0);
}

fn demo_llm_configs() -> Vec<LLMConfigDto> {
    vec![
        LLMConfigDto {
            id: "llm-demo-anthropic".to_owned(),
            provider: "anthropic".to_owned(),
            name: "Anthropic".to_owned(),
            base_url: "https://api.anthropic.com".to_owned(),
            default_protocol_dialect: "anthropic".to_owned(),
            models: vec![
                crate::api::LLMConfigModelDto {
                    name: "claude-sonnet-4.6".to_owned(),
                    enabled: true,
                },
                crate::api::LLMConfigModelDto {
                    name: "claude-haiku-4.5".to_owned(),
                    enabled: true,
                },
                crate::api::LLMConfigModelDto {
                    name: "claude-opus-4.5".to_owned(),
                    enabled: false,
                },
            ],
        },
        LLMConfigDto {
            id: "llm-demo-deepseek".to_owned(),
            provider: "openai".to_owned(),
            name: "DeepSeek".to_owned(),
            base_url: "https://api.deepseek.com/v1".to_owned(),
            default_protocol_dialect: "openai".to_owned(),
            models: vec![crate::api::LLMConfigModelDto {
                name: "deepseek/deepseek-flash".to_owned(),
                enabled: true,
            }],
        },
    ]
}

fn render_traj_row(
    ui: &mut egui::Ui,
    theme: &Theme,
    row: &trajectory::TrajRow,
    expanded: &mut HashSet<i64>,
) {
    let tone = traj_tone(row.kind, row.state);
    let response = egui::Frame::new()
        .corner_radius(egui::CornerRadius::same(theme.radius.button))
        .inner_margin(Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                Badge::new(row.kind.tag()).tone(tone).show(ui);
                let text = row.text.replace('\n', " ");
                ui.add(
                    egui::Label::new(RichText::new(text).size(12.0).color(
                        if row.kind == RowKind::System {
                            theme.palette.label_tertiary
                        } else {
                            theme.palette.label_secondary
                        },
                    ))
                    .truncate(),
                );
                if row.state == RowState::Running {
                    Spinner::new().show(ui);
                }
            });
        })
        .response
        .interact(egui::Sense::click());
    if row.has_detail() && response.clicked() && !expanded.remove(&row.seq) {
        expanded.insert(row.seq);
    }
    if row.has_detail() && expanded.contains(&row.seq) {
        egui::Frame::new()
            .fill(theme.palette.surface_inset)
            .corner_radius(egui::CornerRadius::same(theme.radius.button))
            .inner_margin(Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for line in row.detail.lines().take(60) {
                    ui.add(
                        egui::Label::new(
                            RichText::new(truncate(line, 160))
                                .font(theme.font_id(TextRole::MonoSmall))
                                .color(theme.palette.label_secondary),
                        )
                        .selectable(true)
                        .wrap(),
                    );
                }
            });
    }
}

fn traj_tone(kind: RowKind, state: RowState) -> Tone {
    match state {
        RowState::Error => return Tone::Danger,
        RowState::Pending | RowState::Running => return Tone::Warning,
        RowState::Muted => return Tone::Neutral,
        RowState::Ok => {}
    }
    match kind {
        RowKind::User => Tone::Accent,
        RowKind::Assistant => Tone::Success,
        RowKind::Think => Tone::Neutral,
        RowKind::Tool => Tone::Accent,
        RowKind::Ask | RowKind::Permission => Tone::Warning,
        RowKind::Delegate => Tone::Accent,
        RowKind::Compacted | RowKind::System => Tone::Neutral,
        RowKind::Error => Tone::Danger,
    }
}

fn session_state(
    session: &SessionDto,
    activity: &HashMap<String, ActivityDto>,
) -> (Tone, &'static str) {
    if let Some(state) = activity.get(&session.id) {
        match state.state.as_str() {
            "running" => return (Tone::Accent, "运行中"),
            "awaiting_approval" => return (Tone::Warning, "等待审批"),
            "awaiting_ask" => return (Tone::Warning, "等待回答"),
            _ => {}
        }
    }
    match session.status.as_str() {
        "running" => (Tone::Accent, "运行中"),
        "failed" | "error" => (Tone::Danger, "失败"),
        "cancelled" | "canceled" => (Tone::Warning, "已取消"),
        "completed" => (Tone::Success, ""),
        _ => (Tone::Neutral, ""),
    }
}

fn todo_label(status: &str) -> &str {
    match status {
        "in_progress" => "进行中",
        "completed" => "完成",
        "cancelled" => "取消",
        _ => "待办",
    }
}

fn todo_tone(status: &str) -> Tone {
    match status {
        "in_progress" => Tone::Accent,
        "completed" => Tone::Success,
        "cancelled" => Tone::Warning,
        _ => Tone::Neutral,
    }
}

fn plan_prefill(plan: &PlanDoc) -> String {
    let mut text = String::new();
    if !plan.plan.is_empty() {
        text.push_str(&plan.plan);
    }
    if !plan.todos.is_empty() {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        for todo in &plan.todos {
            let mark = if todo.status == "completed" { "x" } else { " " };
            text.push_str(&format!("- [{mark}] {}\n", todo.content));
        }
    }
    text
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

fn is_file_tool(name: &str) -> bool {
    matches!(
        name,
        "edit" | "edit_file" | "multiedit" | "write" | "write_file" | "patch" | "apply_patch"
    )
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

fn is_process_kind(kind: &str) -> bool {
    kind.starts_with("tool.")
        || matches!(
            kind,
            "agent.thinking" | "context.compacted" | "capability.activated"
        )
}

fn is_noise(kind: &str) -> bool {
    matches!(
        kind,
        "turn.started"
            | "turn.ended"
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
    format!("未命名项目 · {}", short_id(&project.id))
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
            name: "未分组".to_owned(),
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

fn human_size(size: i64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    }
}

fn truncate(text: &str, max: usize) -> String {
    let mut result: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        result.push('…');
    }
    result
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
        }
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
}
