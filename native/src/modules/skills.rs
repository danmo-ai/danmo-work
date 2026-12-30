//! Skills (技能库): master-detail list + editor, mirroring the Web view.

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::prelude::*;

use super::dto::{Skill, SkillFile};
use super::{
    bottom_bar, detail_empty, detail_header, field, group_label, list_empty, list_row, one_line,
    page_shell_split, section, split_page, Module, ModuleCtx, Remote,
};

/// The file editor dialog: create a resource file or edit an existing one.
struct FileEditor {
    editing: bool,
    path: String,
    content: String,
}

#[derive(Default)]
pub struct SkillsModule {
    skills: Remote<Vec<Skill>>,
    projects: Remote<Vec<crate::api::ProjectDto>>,
    selected: Option<String>,
    form: Option<Skill>,
    tab: usize,
    market_tab: bool,
    market: Remote<crate::api::MarketCatalogDto>,
    market_sources: Remote<Vec<crate::api::MarketSourceDto>>,
    market_selected: Option<String>,
    request_market: bool,
    market_refresh: bool,
    market_ui: super::MarketUiState,
    filter: String,
    files: Remote<Vec<SkillFile>>,
    files_for: Option<String>,
    file_editor: Option<FileEditor>,
    viewer: Option<(String, String)>,
    import_open: bool,
    import_path: String,
    meta_rows: Vec<(String, String)>,
    pending_keyword: String,
    pending_tool: String,
    confirm_file_delete: Option<String>,
    confirm_delete: bool,
}

impl SkillsModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) -> bool {
        if !ctx.network {
            self.seed_demo();
            if self.market.value().is_none() {
                self.market.set(super::demo_market("skill"));
            }
            if self.market_sources.value().is_none() {
                self.market_sources.set(super::demo_market_sources());
            }
        }
        ctx.load(&mut self.skills, |api| {
            let mut items: Vec<Skill> = api.get_json("/skills")?;
            if let Ok(projects) = api.projects() {
                for project in projects {
                    let path = format!("/skills?project_id={}", project.id);
                    if let Ok(mut project_skills) = api.get_json::<Vec<Skill>>(&path) {
                        for skill in project_skills.drain(..) {
                            if !items.iter().any(|item| item.id == skill.id) {
                                items.push(skill);
                            }
                        }
                    }
                }
            }
            Ok(items)
        });
        ctx.load(&mut self.projects, |api| api.projects());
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
        let projects = self.projects.value().cloned().unwrap_or_default();
        let mut all = self.skills.value().cloned().unwrap_or_default();
        all.sort_by_key(|skill| {
            let name = if skill.name.is_empty() {
                skill.id.as_str()
            } else {
                skill.name.as_str()
            };
            name.to_lowercase()
        });
        let filter = self.filter.trim().to_lowercase();
        let items: Vec<Skill> = all
            .iter()
            .filter(|s| {
                filter.is_empty()
                    || s.id.to_lowercase().contains(&filter)
                    || s.name.to_lowercase().contains(&filter)
            })
            .cloned()
            .collect();
        if self.form.is_none() && !self.market_tab {
            let preferred = self
                .selected
                .as_ref()
                .and_then(|id| items.iter().find(|skill| &skill.id == id))
                .or_else(|| items.first());
            if let Some(skill) = preferred.cloned() {
                self.select(&skill);
            }
        }
        let selected_id = self.selected.clone();
        if let Some(id) = selected_id.clone() {
            if self.files_for.as_deref() != Some(id.as_str()) {
                self.files.reset();
                self.files_for = Some(id.clone());
            }
            if self.files.value().is_none() && !self.files.loading() {
                ctx.load(&mut self.files, move |api| api.skill_files(&id));
            }
        }
        let market_loading = self.market.loading();
        let market_error = self.market.error().cloned();
        let market_catalog = self.market.value().cloned().unwrap_or_default();
        let market_sources = self.market_sources.value().cloned().unwrap_or_default();
        let market_warnings = market_catalog.warnings.clone();
        let market_log = self.market_ui.log.clone();
        let market_items = if self.market_tab {
            super::market_items(Some(&market_catalog), "skill")
        } else {
            Vec::new()
        };
        let mut market_selected = self.market_selected.clone();
        let right_market_selected = market_selected.clone();
        let mut market_action = None;
        let mut market_refresh = false;
        let mut select: Option<String> = None;
        let mut new_request = false;
        let mut import_request = false;
        let mut refresh = false;
        let mut market = self.market_tab;
        let mut filter_input = self.filter.clone();
        let back = std::cell::Cell::new(false);
        let theme = ctx.theme;
        page_shell_split(
            ui,
            theme,
            Module::Skills.icon(),
            crate::i18n::tr("技能库"),
            |ui| {
                if crate::widgets::page_action(crate::i18n::tr("刷新"))
                    .show(ui)
                    .clicked()
                {
                    refresh = true;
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
                    "native-skills-split",
                    |ui| {
                        let tabs = [
                            (false, crate::i18n::tr("本地")),
                            (true, crate::i18n::tr("市场")),
                        ];
                        Segmented::new("native-skills-source", &mut market, &tabs)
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
                            TextInput::new(&mut filter_input)
                                .accessible_name(crate::i18n::tr("搜索技能"))
                                .placeholder(crate::i18n::tr("搜索技能"))
                                .search(true)
                                .show(ui);
                            ui.add_space(8.0);
                            if items.is_empty() {
                                skill_actions_row(ui, &mut new_request, &mut import_request);
                                list_empty(ui, theme, crate::i18n::tr("还没有技能"));
                            }
                            ScrollArea::vertical()
                                .id_salt("native-skills-list")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    let builtin: Vec<&Skill> =
                                        items.iter().filter(|s| s.builtin).collect();
                                    let custom: Vec<&Skill> = items
                                        .iter()
                                        .filter(|s| {
                                            !s.builtin
                                                && s.market_source.is_empty()
                                                && s.project_id.is_empty()
                                        })
                                        .collect();
                                    let market_skills: Vec<&Skill> = items
                                        .iter()
                                        .filter(|s| !s.builtin && !s.market_source.is_empty())
                                        .collect();
                                    let project_skills: Vec<&Skill> =
                                        items.iter().filter(|s| !s.project_id.is_empty()).collect();
                                    let mut first_group = true;
                                    for (label, group) in [
                                        (crate::i18n::tr("内置技能"), builtin),
                                        (crate::i18n::tr("用户技能"), custom),
                                        (crate::i18n::tr("市场技能"), market_skills),
                                    ] {
                                        if group.is_empty() {
                                            continue;
                                        }
                                        skill_group_header(
                                            ui,
                                            theme,
                                            label,
                                            first_group
                                                .then_some((&mut new_request, &mut import_request)),
                                        );
                                        first_group = false;
                                        for item in group {
                                            skill_row(ui, theme, &selected_id, item, &mut select);
                                        }
                                    }
                                    if !project_skills.is_empty() {
                                        skill_group_header(
                                            ui,
                                            theme,
                                            crate::i18n::tr("项目技能"),
                                            first_group
                                                .then_some((&mut new_request, &mut import_request)),
                                        );
                                        let mut ordered: Vec<String> = projects
                                            .iter()
                                            .map(|project| project.id.clone())
                                            .collect();
                                        for skill in &project_skills {
                                            if !ordered.contains(&skill.project_id) {
                                                ordered.push(skill.project_id.clone());
                                            }
                                        }
                                        for project_id in ordered {
                                            let group: Vec<&&Skill> = project_skills
                                                .iter()
                                                .filter(|s| s.project_id == project_id)
                                                .collect();
                                            if group.is_empty() {
                                                continue;
                                            }
                                            let name = projects
                                                .iter()
                                                .find(|project| project.id == project_id)
                                                .map(|project| project.name.clone())
                                                .unwrap_or_else(|| project_id.clone());
                                            group_label(ui, theme, name.as_str());
                                            for item in group {
                                                skill_row(
                                                    ui,
                                                    theme,
                                                    &selected_id,
                                                    item,
                                                    &mut select,
                                                );
                                            }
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
                                "skill",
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
        self.market_tab = if self.request_market { true } else { market };
        self.request_market = false;
        if self.market_selected != market_selected {
            self.market_selected = market_selected;
            self.market_ui.log = None;
        }
        if market_refresh {
            self.market.reset();
            self.market_refresh = true;
        }
        self.filter = filter_input;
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
                        .install(ctx, "skill", &source_id, &id, &name, overwrite)
                    {
                        self.skills.reset();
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
                        "skill",
                        &id,
                        &name,
                        &source_id,
                        has_uninstall_deps,
                    );
                }
                super::MarketAction::ViewInstalled { .. } => {}
                super::MarketAction::CloseLog => self.market_ui.log = None,
            }
        }
        if self.market_ui.confirm_uninstall(ui, ctx) {
            self.skills.reset();
            self.market.reset();
            self.market_refresh = true;
        }
        if refresh {
            self.form = None;
            self.skills.reset();
            self.files.reset();
        }
        if import_request {
            self.import_path.clear();
            self.import_open = true;
        }
        if new_request {
            self.start_create();
        }
        if let Some(id) = select {
            if let Some(skill) = all.iter().find(|s| s.id == id) {
                self.select(skill);
            }
        }
        self.dialogs(ui, ctx);
        back.get()
    }

    fn start_create(&mut self) {
        self.selected = None;
        self.form = Some(Skill {
            source: "user".to_owned(),
            ..Default::default()
        });
        self.meta_rows.clear();
        self.pending_keyword.clear();
        self.pending_tool.clear();
        self.files.reset();
        self.files_for = None;
        self.tab = 0;
    }

    fn select(&mut self, skill: &Skill) {
        self.selected = Some(skill.id.clone());
        self.form = Some(skill.clone());
        self.meta_rows = skill
            .metadata
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        self.pending_keyword.clear();
        self.pending_tool.clear();
        self.tab = 0;
        self.files.reset();
        self.files_for = Some(skill.id.clone());
    }

    fn detail(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) {
        let theme = ctx.theme;
        let Some(mut form) = self.form.clone() else {
            detail_empty(ui, theme, Icon::Star, crate::i18n::tr("选择技能"));
            ui.add_space(8.0);
            ui.vertical_centered(|ui| {
                ui.horizontal(|ui| {
                    let total = 250.0;
                    ui.add_space(((ui.available_width() - total) * 0.5).max(0.0));
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if Button::primary(crate::i18n::tr("新建技能"))
                        .show(ui)
                        .clicked()
                    {
                        self.start_create();
                    }
                    if Button::new(crate::i18n::tr("导入技能")).show(ui).clicked() {
                        self.import_path.clear();
                        self.import_open = true;
                    }
                    if Button::ghost(crate::i18n::tr("市场")).show(ui).clicked() {
                        self.request_market = true;
                    }
                });
            });
            return;
        };
        let mut save = false;
        let mut delete = false;
        let mut export = false;
        let mut cancel = false;
        let creating = self.selected.is_none();
        let can_delete = !creating && !form.builtin;
        let title = if form.name.is_empty() {
            if creating {
                crate::i18n::tr("新建技能").to_owned()
            } else {
                form.id.clone()
            }
        } else {
            form.name.clone()
        };
        let avatar = initial(&title);
        let files = self.files.value().cloned().unwrap_or_default();
        let tool_count = form.tool_ids.len();
        detail_header(
            ui,
            theme,
            avatar.as_str(),
            title.as_str(),
            |ui| {
                Badge::new(if form.builtin {
                    crate::i18n::tr("内置")
                } else if !form.market_source.is_empty() {
                    crate::i18n::tr("市场")
                } else {
                    crate::i18n::tr("用户")
                })
                .bordered(false)
                .show(ui);
                if !form.id.is_empty() && form.id != form.name {
                    ui.label(
                        RichText::new(form.id.as_str())
                            .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                            .color(theme.palette.label_tertiary),
                    );
                }
            },
            |_| {},
        );
        let mut file_tab = TabItem::new(crate::i18n::tr("文件"));
        if !files.is_empty() {
            file_tab = file_tab.badge(files.len().to_string());
        }
        let mut tool_tab = TabItem::new(crate::i18n::tr("工具"));
        if tool_count > 0 {
            tool_tab = tool_tab.badge(tool_count.to_string());
        }
        let tabs = [
            TabItem::new(crate::i18n::tr("基本信息")),
            TabItem::new(crate::i18n::tr("指令")),
            file_tab,
            tool_tab,
        ];
        PillTabs::new("native-skill-tabs", &mut self.tab, &tabs).show(ui);
        ui.add_space(12.0);
        let read_only = form.builtin;
        ScrollArea::vertical()
            .id_salt("native-skill-detail")
            .auto_shrink([false, false])
            .max_height(ui.available_height() - 64.0)
            .show(ui, |ui| {
                if read_only {
                    super::read_only_banner(
                        ui,
                        theme,
                        crate::i18n::tr("内置技能只读"),
                        crate::i18n::tr("内置技能由产品提供，无法修改或删除；可以导出。"),
                    );
                    ui.add_space(12.0);
                }
                super::read_only_scope(ui, !read_only, |ui| match self.tab {
                    0 => {
                        section(ui, theme, crate::i18n::tr("基本信息"), "", |ui| {
                            ui.columns(2, |columns| {
                                field(&mut columns[0], theme, crate::i18n::tr("名称"), "", |ui| {
                                    TextInput::new(&mut form.name)
                                        .accessible_name(crate::i18n::tr("名称"))
                                        .show(ui)
                                });
                                field(&mut columns[1], theme, crate::i18n::tr("许可"), "", |ui| {
                                    TextInput::new(&mut form.license)
                                        .accessible_name(crate::i18n::tr("许可"))
                                        .placeholder("MIT")
                                        .show(ui)
                                });
                            });
                            ui.add_space(12.0);
                            field(
                                ui,
                                theme,
                                crate::i18n::tr("路径"),
                                crate::i18n::tr("技能在磁盘上的位置，只读。"),
                                |ui| {
                                    let mut path = form.dir.clone();
                                    TextInput::new(&mut path)
                                        .accessible_name(crate::i18n::tr("路径"))
                                        .mono(true)
                                        .clearable(false)
                                        .enabled(false)
                                        .show(ui);
                                },
                            );
                            ui.add_space(12.0);
                            ui.columns(2, |columns| {
                                field(
                                    &mut columns[0],
                                    theme,
                                    crate::i18n::tr("兼容性要求"),
                                    "",
                                    |ui| {
                                        TextInput::new(&mut form.compatibility)
                                            .accessible_name(crate::i18n::tr("兼容性要求"))
                                            .placeholder("Requires git, python3")
                                            .show(ui)
                                    },
                                );
                                field(
                                    &mut columns[1],
                                    theme,
                                    crate::i18n::tr("允许的工具"),
                                    "",
                                    |ui| {
                                        TextInput::new(&mut form.allowed_tools)
                                            .accessible_name(crate::i18n::tr("允许的工具"))
                                            .placeholder("Bash Read")
                                            .show(ui)
                                    },
                                );
                            });
                            ui.add_space(12.0);
                            field(ui, theme, crate::i18n::tr("关键词"), "", |ui| {
                                let mut remove: Option<usize> = None;
                                if !form.keywords.is_empty() {
                                    ui.horizontal_wrapped(|ui| {
                                        for (index, keyword) in form.keywords.iter().enumerate() {
                                            egui::Frame::new()
                                                .fill(theme.palette.surface_inset)
                                                .corner_radius(egui::CornerRadius::same(
                                                    theme.radius.button,
                                                ))
                                                .inner_margin(egui::Margin::symmetric(8, 2))
                                                .show(ui, |ui| {
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            RichText::new(keyword.as_str())
                                                                .font(
                                                                    danmo_ui::theme(ui.ctx())
                                                                        .font_id(TextRole::Caption),
                                                                )
                                                                .color(
                                                                    theme.palette.label_secondary,
                                                                ),
                                                        );
                                                        if crate::widgets::row_action(
                                                            Icon::Close,
                                                            crate::i18n::tr("移除关键词"),
                                                        )
                                                        .show(ui)
                                                        .clicked()
                                                        {
                                                            remove = Some(index);
                                                        }
                                                    });
                                                });
                                        }
                                    });
                                    ui.add_space(6.0);
                                }
                                if let Some(index) = remove {
                                    form.keywords.remove(index);
                                }
                                ui.horizontal(|ui| {
                                    TextInput::new(&mut self.pending_keyword)
                                        .accessible_name(crate::i18n::tr("关键词"))
                                        .placeholder("+")
                                        .width(160.0)
                                        .show(ui);
                                    if Button::new(crate::i18n::tr("添加"))
                                        .variant(ButtonVariant::Secondary)
                                        .size(ControlSize::Small)
                                        .show(ui)
                                        .clicked()
                                        && !self.pending_keyword.trim().is_empty()
                                    {
                                        form.keywords.push(self.pending_keyword.trim().to_owned());
                                        self.pending_keyword.clear();
                                    }
                                });
                            });
                            ui.add_space(12.0);
                            field(ui, theme, crate::i18n::tr("元数据"), "", |ui| {
                                let mut remove: Option<usize> = None;
                                for (index, (key, value)) in self.meta_rows.iter_mut().enumerate() {
                                    ui.horizontal(|ui| {
                                        TextInput::new(key)
                                            .accessible_name(crate::i18n::tr("元数据键"))
                                            .placeholder("key")
                                            .width((ui.available_width() * 0.32).max(90.0))
                                            .show(ui);
                                        TextInput::new(value)
                                            .accessible_name(crate::i18n::tr("元数据值"))
                                            .placeholder("value")
                                            .width((ui.available_width() * 0.55).max(120.0))
                                            .show(ui);
                                        if crate::widgets::row_danger(
                                            Icon::Trash,
                                            crate::i18n::tr("删除"),
                                        )
                                        .show(ui)
                                        .clicked()
                                        {
                                            remove = Some(index);
                                        }
                                    });
                                    ui.add_space(4.0);
                                }
                                if let Some(index) = remove {
                                    self.meta_rows.remove(index);
                                }
                                let add_label = format!("+ {}", crate::i18n::tr("添加"));
                                if Button::new(add_label.as_str())
                                    .variant(ButtonVariant::Ghost)
                                    .size(ControlSize::Small)
                                    .show(ui)
                                    .clicked()
                                {
                                    self.meta_rows.push((String::new(), String::new()));
                                }
                            });
                            ui.add_space(12.0);
                            field(ui, theme, crate::i18n::tr("描述"), "", |ui| {
                                TextInput::new(&mut form.description)
                                    .accessible_name(crate::i18n::tr("描述"))
                                    .placeholder(crate::i18n::tr("一句话说明它什么时候该用。"))
                                    .multiline(4)
                                    .show(ui);
                            });
                            ui.add_space(12.0);
                            field(ui, theme, crate::i18n::tr("系统提示"), "", |ui| {
                                TextInput::new(&mut form.system_hint)
                                    .accessible_name(crate::i18n::tr("系统提示"))
                                    .multiline(4)
                                    .show(ui);
                            });
                        });
                    }
                    1 => {
                        section(
                            ui,
                            theme,
                            "SKILL.md",
                            crate::i18n::tr("技能正文，支持 Markdown。"),
                            |ui| {
                                TextInput::new(&mut form.body)
                                    .accessible_name("SKILL.md")
                                    .multiline(20)
                                    .show(ui);
                            },
                        );
                    }
                    2 => {
                        section(ui, theme, crate::i18n::tr("文件"), "", |ui| {
                            let mut add_file = false;
                            let mut edit_file: Option<(String, String)> = None;
                            let mut view_file: Option<SkillFile> = None;
                            let mut remove_file: Option<String> = None;
                            ui.horizontal(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if Button::new(crate::i18n::tr("添加文件"))
                                            .size(ControlSize::Small)
                                            .enabled(!creating)
                                            .show(ui)
                                            .clicked()
                                        {
                                            add_file = true;
                                        }
                                    },
                                );
                            });
                            ui.add_space(8.0);
                            if files.is_empty() {
                                ui.label(
                                    RichText::new(crate::i18n::tr("还没有文件"))
                                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                                        .color(theme.palette.label_tertiary),
                                );
                            }
                            for file in &files {
                                egui::Frame::new()
                                    .fill(theme.palette.surface_inset)
                                    .corner_radius(egui::CornerRadius::same(theme.radius.button))
                                    .inner_margin(egui::Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            let buttons_width = 170.0;
                                            let width =
                                                (ui.available_width() - buttons_width).max(80.0);
                                            let font = theme.font_id(TextRole::Caption);
                                            let galley = super::ellipsized(
                                                ui,
                                                file.path.as_str(),
                                                font.clone(),
                                                theme.palette.label_primary,
                                                width,
                                            );
                                            ui.add(egui::Label::new(galley));
                                            ui.label(
                                                RichText::new(format_size(file.size))
                                                    .font(font)
                                                    .color(theme.palette.label_tertiary),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if Button::new(crate::i18n::tr("删除"))
                                                        .variant(ButtonVariant::Ghost)
                                                        .size(ControlSize::Small)
                                                        .show(ui)
                                                        .clicked()
                                                    {
                                                        remove_file = Some(file.path.clone());
                                                    }
                                                    if Button::new(crate::i18n::tr("编辑"))
                                                        .variant(ButtonVariant::Ghost)
                                                        .size(ControlSize::Small)
                                                        .show(ui)
                                                        .clicked()
                                                    {
                                                        edit_file = Some((
                                                            file.path.clone(),
                                                            String::new(),
                                                        ));
                                                    }
                                                    if Button::new(crate::i18n::tr("查看"))
                                                        .variant(ButtonVariant::Ghost)
                                                        .size(ControlSize::Small)
                                                        .show(ui)
                                                        .clicked()
                                                    {
                                                        view_file = Some(file.clone());
                                                    }
                                                },
                                            );
                                        });
                                    });
                                ui.add_space(6.0);
                            }
                            if add_file {
                                self.file_editor = Some(FileEditor {
                                    editing: false,
                                    path: "references/".to_owned(),
                                    content: String::new(),
                                });
                            }
                            if let Some((path, _)) = edit_file {
                                self.open_file_editor(ctx, path);
                            }
                            if let Some(file) = view_file {
                                self.open_viewer(ctx, file);
                            }
                            if let Some(path) = remove_file {
                                self.confirm_file_delete = Some(path);
                            }
                        });
                    }
                    _ => {
                        section(
                            ui,
                            theme,
                            crate::i18n::tr("工具"),
                            crate::i18n::tr("技能运行时可以调用的内置工具 ID。"),
                            |ui| {
                                ui.horizontal(|ui| {
                                    TextInput::new(&mut self.pending_tool)
                                        .accessible_name(crate::i18n::tr("工具 ID"))
                                        .placeholder("search_kb")
                                        .width(220.0)
                                        .show(ui);
                                    if Button::new(crate::i18n::tr("添加工具"))
                                        .size(ControlSize::Small)
                                        .show(ui)
                                        .clicked()
                                        && !self.pending_tool.trim().is_empty()
                                    {
                                        let id = self.pending_tool.trim().to_owned();
                                        if !form.tool_ids.contains(&id) {
                                            form.tool_ids.push(id);
                                        }
                                        self.pending_tool.clear();
                                    }
                                });
                                ui.add_space(8.0);
                                if form.tool_ids.is_empty() {
                                    ui.label(
                                        RichText::new(crate::i18n::tr("暂无工具"))
                                            .font(
                                                danmo_ui::theme(ui.ctx())
                                                    .font_id(TextRole::Caption),
                                            )
                                            .color(theme.palette.label_tertiary),
                                    );
                                } else {
                                    let mut remove: Option<usize> = None;
                                    for (index, id) in form.tool_ids.iter().enumerate() {
                                        egui::Frame::new()
                                            .fill(theme.palette.surface_inset)
                                            .corner_radius(egui::CornerRadius::same(
                                                theme.radius.button,
                                            ))
                                            .inner_margin(egui::Margin::symmetric(10, 6))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new(id.as_str())
                                                            .font(
                                                                theme.font_id(TextRole::MonoSmall),
                                                            )
                                                            .color(theme.palette.label_primary),
                                                    );
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            if crate::widgets::row_action(
                                                                Icon::Trash,
                                                                crate::i18n::tr("删除"),
                                                            )
                                                            .show(ui)
                                                            .clicked()
                                                            {
                                                                remove = Some(index);
                                                            }
                                                        },
                                                    );
                                                });
                                            });
                                        ui.add_space(6.0);
                                    }
                                    if let Some(index) = remove {
                                        form.tool_ids.remove(index);
                                    }
                                }
                            },
                        );
                    }
                });
            });
        bottom_bar(
            ui,
            theme,
            if read_only {
                None
            } else {
                Some(Keybinding::key(egui::Key::S).command())
            },
            |ui| {
                if !read_only
                    && Button::primary(if creating {
                        crate::i18n::tr("创建")
                    } else {
                        crate::i18n::tr("保存")
                    })
                    .show(ui)
                    .clicked()
                {
                    save = true;
                }
                if !creating
                    && Button::new(crate::i18n::tr("导出"))
                        .icon(Icon::Download)
                        .show(ui)
                        .clicked()
                {
                    export = true;
                }
                if creating && Button::new(crate::i18n::tr("取消")).show(ui).clicked() {
                    cancel = true;
                }
                if can_delete
                    && Button::danger(crate::i18n::tr("删除技能"))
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
            self.files.reset();
            self.files_for = None;
            return;
        }
        self.form = Some(form.clone());
        if save {
            self.save_current(ctx);
        }
        if export && !form.id.is_empty() && ctx.network {
            match ctx.api.skill_export_md(&form.id) {
                Ok(md) => {
                    if let Some(path) = rfd::FileDialog::new().set_file_name("SKILL.md").save_file()
                    {
                        match std::fs::write(&path, md) {
                            Ok(()) => ctx
                                .toasts
                                .success(ctx.ctx, crate::i18n::tr("已导出 SKILL.md")),
                            Err(error) => {
                                let message = format!("{}: {error}", crate::i18n::tr("导出失败"));
                                ctx.toasts.danger(ctx.ctx, message.as_str());
                            }
                        }
                    }
                }
                Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
            }
        }
        if delete && !form.id.is_empty() {
            self.confirm_delete = true;
        }
        if self.confirm_delete {
            let mut open = true;
            let message = format!(
                "{} {}",
                crate::i18n::tr("删除该技能后无法恢复："),
                form.name
            );
            if danmo_ui::widgets::confirm(
                ui.ctx(),
                "native-skill-delete",
                &mut open,
                crate::i18n::tr("删除技能"),
                message.as_str(),
                crate::i18n::tr("确认删除"),
                crate::i18n::tr("取消"),
                true,
            ) {
                let mut deleted = true;
                if ctx.network {
                    match ctx.api.delete_skill(&form.id) {
                        Ok(()) => {
                            self.skills.reset();
                            self.files.reset();
                        }
                        Err(error) => {
                            ctx.toasts.danger(ctx.ctx, error.as_str());
                            deleted = false;
                        }
                    }
                } else if let Some(items) = self.skills.value().cloned() {
                    let kept: Vec<Skill> = items.into_iter().filter(|s| s.id != form.id).collect();
                    self.skills.set(kept);
                }
                if deleted {
                    self.form = None;
                    self.selected = None;
                    self.files_for = None;
                    ctx.toasts.success(ctx.ctx, crate::i18n::tr("已删除"));
                }
                self.confirm_delete = false;
            } else if !open {
                self.confirm_delete = false;
            }
        }
    }

    fn open_file_editor(&mut self, ctx: &mut ModuleCtx, path: String) {
        if let Some(id) = self.selected.clone() {
            if ctx.network {
                match ctx.api.skill_file_text(&id, &path) {
                    Ok(content) => {
                        self.file_editor = Some(FileEditor {
                            editing: true,
                            path,
                            content,
                        });
                    }
                    Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
                }
            } else {
                self.file_editor = Some(FileEditor {
                    editing: true,
                    path,
                    content: String::new(),
                });
            }
        }
    }

    fn open_viewer(&mut self, ctx: &mut ModuleCtx, file: SkillFile) {
        if let Some(id) = self.selected.clone() {
            if ctx.network {
                match ctx.api.skill_file_text(&id, &file.path) {
                    Ok(content) => self.viewer = Some((file.path, content)),
                    Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
                }
            } else {
                self.viewer = Some((file.path, String::new()));
            }
        }
    }

    /// Save the skill being created/edited (⌘S or the footer's 保存).
    pub fn save_current(&mut self, ctx: &mut ModuleCtx) -> bool {
        let Some(mut form) = self.form.clone() else {
            return false;
        };
        if form.builtin {
            ctx.toasts
                .warning(ctx.ctx, crate::i18n::tr("内置技能只读，无法保存"));
            return false;
        }
        let name = form.name.trim().to_owned();
        if name.is_empty() {
            ctx.toasts
                .warning(ctx.ctx, crate::i18n::tr("请填写技能名称"));
            return false;
        }
        form.name = name.clone();
        form.metadata = self
            .meta_rows
            .iter()
            .filter(|(key, _)| !key.trim().is_empty())
            .map(|(key, value)| (key.trim().to_owned(), value.clone()))
            .collect();
        let creating = self.selected.is_none();
        if creating {
            form.id = name.clone();
        }
        let id = form.id.clone();
        if ctx.network {
            let body = serde_json::to_value(&form).unwrap_or_default();
            let result = if creating {
                ctx.api.save_skill(None, body)
            } else {
                ctx.api.save_skill(Some(&id), body)
            };
            match result {
                Ok(saved_id) => {
                    if !saved_id.is_empty() {
                        form.id = saved_id;
                    }
                }
                Err(error) => {
                    ctx.toasts.danger(ctx.ctx, error.as_str());
                    return false;
                }
            }
            self.skills.reset();
        } else if let Some(items) = self.skills.value().cloned() {
            let mut kept = items;
            if let Some(item) = kept.iter_mut().find(|s| s.id == form.id) {
                *item = form.clone();
            } else {
                kept.push(form.clone());
            }
            self.skills.set(kept);
        }
        self.selected = Some(form.id.clone());
        self.form = Some(form);
        ctx.toasts.success(
            ctx.ctx,
            crate::i18n::tr(if creating { "已创建" } else { "已保存" }),
        );
        true
    }

    fn dialogs(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) {
        let egui_ctx = ui.ctx().clone();
        let theme = ctx.theme;

        if let Some(mut editor) = self.file_editor.take() {
            let mut open = true;
            let mut save = false;
            let mut cancel = false;
            danmo_ui::widgets::Dialog::new(
                "native-skill-file-editor",
                if editor.editing {
                    crate::i18n::tr("编辑文件")
                } else {
                    crate::i18n::tr("添加文件")
                },
            )
            .width(680.0)
            .show(&egui_ctx, &mut open, |ui| {
                field(
                    ui,
                    theme,
                    crate::i18n::tr("文件路径"),
                    crate::i18n::tr("相对于技能目录，例如 references/notes.md。"),
                    |ui| {
                        TextInput::new(&mut editor.path)
                            .accessible_name(crate::i18n::tr("文件路径"))
                            .mono(true)
                            .enabled(!editor.editing)
                            .placeholder("references/")
                            .show(ui);
                    },
                );
                ui.add_space(8.0);
                field(ui, theme, crate::i18n::tr("文件内容"), "", |ui| {
                    TextInput::new(&mut editor.content)
                        .accessible_name(crate::i18n::tr("文件内容"))
                        .mono(true)
                        .multiline(16)
                        .show(ui);
                });
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if Button::primary(crate::i18n::tr("保存"))
                            .enabled(!editor.path.trim().is_empty())
                            .show(ui)
                            .clicked()
                        {
                            save = true;
                        }
                        if Button::new(crate::i18n::tr("取消")).show(ui).clicked() {
                            cancel = true;
                        }
                    });
                });
            });
            if save {
                let id = self.selected.clone().unwrap_or_default();
                let path = editor.path.trim().to_owned();
                let mut failed = false;
                if ctx.network {
                    match ctx.api.save_skill_file(&id, &path, &editor.content) {
                        Ok(()) => {
                            self.files.reset();
                            ctx.toasts.success(
                                ctx.ctx,
                                if editor.editing {
                                    crate::i18n::tr("文件已保存")
                                } else {
                                    crate::i18n::tr("文件已创建")
                                },
                            );
                        }
                        Err(error) => {
                            ctx.toasts.danger(ctx.ctx, error.as_str());
                            failed = true;
                        }
                    }
                } else {
                    if let Some(mut files) = self.files.value().cloned() {
                        let size = editor.content.len() as i64;
                        if let Some(existing) = files.iter_mut().find(|file| file.path == path) {
                            existing.size = size;
                        } else {
                            files.push(SkillFile {
                                id: format!("{id}:{path}"),
                                skill_id: id.clone(),
                                path: path.clone(),
                                size,
                            });
                        }
                        self.files.set(files);
                    }
                    ctx.toasts.success(ctx.ctx, crate::i18n::tr("已保存"));
                }
                if failed {
                    self.file_editor = Some(editor);
                }
            } else if !cancel && open {
                self.file_editor = Some(editor);
            }
        }

        if let Some((path, content)) = self.viewer.clone() {
            let mut open = true;
            danmo_ui::widgets::Dialog::new("native-skill-file-viewer", path.as_str())
                .width(680.0)
                .show(&egui_ctx, &mut open, |ui| {
                    egui::Frame::new()
                        .fill(theme.palette.bg_group)
                        .corner_radius(egui::CornerRadius::same(theme.radius.card))
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(content.as_str())
                                            .font(theme.font_id(TextRole::Mono))
                                            .color(theme.palette.label_primary),
                                    )
                                    .wrap(),
                                );
                            });
                        });
                });
            if !open {
                self.viewer = None;
            }
        }

        if self.import_open {
            let mut open = true;
            let mut path = self.import_path.clone();
            let mut import = false;
            let mut cancel = false;
            danmo_ui::widgets::Dialog::new("native-skill-import", crate::i18n::tr("导入技能"))
                .width(460.0)
                .show(&egui_ctx, &mut open, |ui| {
                    field(
                        ui,
                        theme,
                        crate::i18n::tr("目录路径"),
                        crate::i18n::tr("包含 SKILL.md 的技能目录。"),
                        |ui| {
                            TextInput::new(&mut path)
                                .accessible_name(crate::i18n::tr("目录路径"))
                                .placeholder("/path/to/skill-directory")
                                .mono(true)
                                .show(ui);
                        },
                    );
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if Button::primary(crate::i18n::tr("导入"))
                                .enabled(!path.trim().is_empty())
                                .show(ui)
                                .clicked()
                            {
                                import = true;
                            }
                            if Button::new(crate::i18n::tr("取消")).show(ui).clicked() {
                                cancel = true;
                            }
                        });
                    });
                });
            self.import_path = path;
            if import {
                let path = self.import_path.trim().to_owned();
                match ctx.api.import_skill(&path) {
                    Ok(id) => {
                        self.import_open = false;
                        self.skills.reset();
                        self.selected = Some(id);
                        self.form = None;
                        self.files_for = None;
                        ctx.toasts.success(ctx.ctx, crate::i18n::tr("已导入技能"));
                    }
                    Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
                }
            } else if cancel || !open {
                self.import_open = false;
            }
        }

        if let Some(path) = self.confirm_file_delete.clone() {
            let mut open = true;
            let message = format!("{} {}", crate::i18n::tr("删除文件后无法恢复："), path);
            if danmo_ui::widgets::confirm(
                &egui_ctx,
                "native-skill-file-delete",
                &mut open,
                crate::i18n::tr("删除文件"),
                message.as_str(),
                crate::i18n::tr("删除"),
                crate::i18n::tr("取消"),
                true,
            ) {
                let id = self.selected.clone().unwrap_or_default();
                if ctx.network {
                    match ctx.api.delete_skill_file(&id, &path) {
                        Ok(()) => {
                            self.files.reset();
                            ctx.toasts.success(ctx.ctx, crate::i18n::tr("文件已删除"));
                        }
                        Err(error) => ctx.toasts.danger(ctx.ctx, error.as_str()),
                    }
                }
                self.confirm_file_delete = None;
            } else if !open {
                self.confirm_file_delete = None;
            }
        }
    }

    fn seed_demo(&mut self) {
        if self.skills.value().is_some() {
            return;
        }
        self.projects.set(Vec::new());
        self.skills.set(vec![
            Skill {
                id: "brainstorming".to_owned(),
                name: "brainstorming".to_owned(),
                description: "Clarify intent before building.".to_owned(),
                builtin: true,
                source: "builtin".to_owned(),
                body: "# Brainstorming\n\n先问清目标，再给方案。".to_owned(),
                license: "MIT".to_owned(),
                dir: "~/.danmo-work/skills/brainstorming".to_owned(),
                allowed_tools: "Read Grep".to_owned(),
                keywords: vec!["ideation".to_owned(), "planning".to_owned()],
                tool_ids: vec!["read_file".to_owned()],
                system_hint: "先问清目标，再给方案。".to_owned(),
                ..Default::default()
            },
            Skill {
                id: "white-model-previz".to_owned(),
                name: "white-model-previz".to_owned(),
                description: "Blender blockout previz.".to_owned(),
                builtin: true,
                source: "builtin".to_owned(),
                body: "# 白模预演".to_owned(),
                ..Default::default()
            },
        ]);
    }
}

fn skill_list_actions(ui: &mut egui::Ui, new_request: &mut bool, import_request: &mut bool) {
    if crate::widgets::row_action(Icon::Plus, crate::i18n::tr("新建技能"))
        .show(ui)
        .clicked()
    {
        *new_request = true;
    }
    if crate::widgets::row_action(Icon::Folder, crate::i18n::tr("导入技能"))
        .show(ui)
        .clicked()
    {
        *import_request = true;
    }
}

fn skill_actions_row(ui: &mut egui::Ui, new_request: &mut bool, import_request: &mut bool) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            skill_list_actions(ui, new_request, import_request);
        });
    });
}

fn skill_group_header(
    ui: &mut egui::Ui,
    theme: &Theme,
    text: &str,
    actions: Option<(&mut bool, &mut bool)>,
) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(
            RichText::new(text)
                .font(theme.medium_font(11.0))
                .color(theme.palette.label_tertiary),
        );
        if let Some((new_request, import_request)) = actions {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                skill_list_actions(ui, new_request, import_request);
            });
        }
    });
    ui.add_space(4.0);
}

fn skill_row(
    ui: &mut egui::Ui,
    theme: &danmo_ui::Theme,
    selected_id: &Option<String>,
    skill: &Skill,
    select: &mut Option<String>,
) {
    let active = selected_id.as_deref() == Some(skill.id.as_str());
    let title = if skill.name.is_empty() {
        skill.id.as_str()
    } else {
        skill.name.as_str()
    };
    let subtitle = skill_row_subtitle(skill);
    let trailing = skill_row_badge(skill);
    if list_row(
        ui,
        theme,
        active,
        initial(title).as_str(),
        title,
        subtitle.as_str(),
        trailing,
    )
    .clicked()
    {
        *select = Some(skill.id.clone());
    }
}

/// Project skills keep the on-disk path so two copies of the same name stay
/// apart. Other skills show the one-line description; imported skills without
/// a description fall back to the imported marker.
fn skill_row_subtitle(skill: &Skill) -> String {
    if !skill.project_id.is_empty() && !skill.dir.trim().is_empty() {
        return skill.dir.clone();
    }
    let description = one_line(&skill.description);
    if !description.is_empty() {
        return description;
    }
    if skill.project_id.is_empty()
        && !skill.builtin
        && skill.market_source.is_empty()
        && !skill.source_path.is_empty()
    {
        return crate::i18n::tr("已导入").to_owned();
    }
    String::new()
}

fn skill_row_badge(skill: &Skill) -> Option<(&'static str, Tone)> {
    if skill.project_id.is_empty()
        && !skill.builtin
        && skill.market_source.is_empty()
        && !skill.source_path.is_empty()
        && !one_line(&skill.description).is_empty()
    {
        Some((crate::i18n::tr("已导入"), Tone::Neutral))
    } else {
        None
    }
}

fn initial(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_owned())
}

fn format_size(bytes: i64) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(description: &str) -> Skill {
        Skill {
            id: "demo".to_owned(),
            name: "demo".to_owned(),
            description: description.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn builtin_skill_row_uses_the_description() {
        let mut item = skill("Clarify intent\nbefore building.");
        item.builtin = true;
        assert_eq!(skill_row_subtitle(&item), "Clarify intent before building.");
        assert!(skill_row_badge(&item).is_none());
    }

    #[test]
    fn project_skill_row_keeps_the_path() {
        let mut item = skill("Project copy.");
        item.project_id = "proj".to_owned();
        item.dir = "/tmp/proj/.danmo-work/skills/demo".to_owned();
        assert_eq!(
            skill_row_subtitle(&item),
            "/tmp/proj/.danmo-work/skills/demo"
        );
    }

    #[test]
    fn imported_skill_row_keeps_the_imported_marker() {
        let mut item = skill("Imported workflow.");
        item.source_path = "/tmp/demo".to_owned();
        assert_eq!(skill_row_subtitle(&item), "Imported workflow.");
        assert_eq!(
            skill_row_badge(&item).map(|(label, _)| label),
            Some(crate::i18n::tr("已导入"))
        );

        item.description.clear();
        assert_eq!(skill_row_subtitle(&item), crate::i18n::tr("已导入"));
        assert!(skill_row_badge(&item).is_none());
    }
}
