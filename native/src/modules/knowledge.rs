//! Knowledge (知识库): master-detail base/doc list + Markdown editor.

use danmo_ui::egui::{self, RichText, ScrollArea};
use danmo_ui::markdown::MarkdownView;
use danmo_ui::prelude::*;

use super::dto::{KnowledgeBase, KnowledgeDoc};
use super::{
    bottom_bar, detail_empty, detail_header, field, list_header, list_row, page_shell, section,
    split_page, Module, ModuleCtx, Remote,
};

#[derive(Default)]
pub struct KnowledgeModule {
    bases: Remote<Vec<KnowledgeBase>>,
    docs: Remote<Vec<KnowledgeDoc>>,
    doc: Remote<KnowledgeDoc>,
    kb: Option<String>,
    doc_id: Option<String>,
    editing: bool,
    edit_title: String,
    edit_content: String,
    base_editor: Option<(Option<String>, String, String)>,
    doc_query: String,
    heading_request: Option<usize>,
    doc_cache: Option<(String, String, MarkdownView)>,
    confirm_delete_doc: bool,
    confirm_delete_base: bool,
}

impl KnowledgeModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) -> bool {
        if !ctx.network {
            self.seed_demo();
        }
        let default_base_name = crate::i18n::tr("默认知识库").to_owned();
        ctx.load(&mut self.bases, move |api| {
            let mut bases: Vec<KnowledgeBase> = api.get_json("/knowledge/bases")?;
            if bases.is_empty() {
                api.create_base(&default_base_name, "")?;
                bases = api.get_json("/knowledge/bases")?;
            }
            Ok(bases)
        });
        let mut bases = self.bases.value().cloned().unwrap_or_default();
        bases.sort_by_key(|base| base.name.to_lowercase());
        if self.kb.is_none() && !bases.is_empty() {
            self.kb = bases
                .iter()
                .find(|base| base.id == "kb-default")
                .or_else(|| bases.first())
                .map(|base| base.id.clone());
        }
        if let Some(kb) = self.kb.clone() {
            if self.docs.value().is_none() && !self.docs.loading() {
                ctx.load(&mut self.docs, move |api| {
                    api.get_json(&format!("/knowledge/bases/{kb}/docs"))
                });
            }
        }
        let mut docs = self.docs.value().cloned().unwrap_or_default();
        docs.sort_by_key(|doc| doc.title.to_lowercase());
        if !ctx.network {
            if let Some(doc_id) = self.doc_id.clone() {
                if self.doc.value().is_none() {
                    if let Some(doc) = docs.iter().find(|d| d.id == doc_id) {
                        self.doc.set(doc.clone());
                    }
                }
            }
        }
        if let Some(doc_id) = self.doc_id.clone() {
            if self.doc.value().is_none() && !self.doc.loading() {
                ctx.load(&mut self.doc, move |api| {
                    api.get_json(&format!("/knowledge/docs/{doc_id}"))
                });
            }
        }
        if self.doc_id.is_none() && !self.editing && self.doc.value().is_none() {
            if let Some(first) = docs.first() {
                self.doc_id = Some(first.id.clone());
                self.doc.reset();
            }
        }
        let kb = self.kb.clone();
        let doc_id = self.doc_id.clone();
        let creating_doc = self.editing && doc_id.is_none();
        let new_doc_title = if self.edit_title.trim().is_empty() {
            crate::i18n::tr("新建文档").to_owned()
        } else {
            self.edit_title.trim().to_owned()
        };
        let mut select_doc: Option<String> = None;
        let mut new_doc = false;
        let mut new_base = false;
        let mut edit_base = false;
        let mut delete_base = false;
        let mut refresh = false;
        let mut kb_select = kb.clone().unwrap_or_default();
        let back = std::cell::Cell::new(false);
        let theme = ctx.theme;
        page_shell(
            ui,
            theme,
            Module::Knowledge.icon(),
            crate::i18n::tr("知识库"),
            crate::i18n::tr("把文档放进知识库，Agent 回答时按需检索。"),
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
                    "native-knowledge-split",
                    |ui| {
                        ui.horizontal(|ui| {
                            let options: Vec<(String, String)> = bases
                                .iter()
                                .map(|b| (b.id.clone(), b.name.clone()))
                                .collect();
                            let refs: Vec<(String, &str)> = options
                                .iter()
                                .map(|(id, name)| (id.clone(), name.as_str()))
                                .collect();
                            if !refs.is_empty() {
                                Select::new("native-kb-select", &mut kb_select, &refs)
                                    .width((ui.available_width() - 64.0).max(120.0))
                                    .show(ui);
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    MenuButton::new(crate::i18n::tr("知识库设置"))
                                        .icon(Icon::MoreHorizontal)
                                        .icon_only(true)
                                        .width(160.0)
                                        .show(ui, |ui| {
                                            if menu_item(
                                                ui,
                                                crate::i18n::tr("设置"),
                                                Some(Icon::Sliders),
                                                None,
                                                true,
                                            )
                                            .clicked()
                                            {
                                                edit_base = true;
                                            }
                                            menu_separator(ui);
                                            if menu_item_danger(
                                                ui,
                                                crate::i18n::tr("删除"),
                                                Some(Icon::Trash),
                                                None,
                                                bases.len() > 1,
                                            )
                                            .clicked()
                                            {
                                                delete_base = true;
                                            }
                                        });
                                    if crate::widgets::row_action(
                                        Icon::Plus,
                                        crate::i18n::tr("新建知识库"),
                                    )
                                    .show(ui)
                                    .clicked()
                                    {
                                        new_base = true;
                                    }
                                },
                            );
                        });
                        ui.add_space(10.0);
                        new_doc |= list_header(
                            ui,
                            theme,
                            crate::i18n::tr("文档"),
                            docs.len(),
                            Some(crate::i18n::tr("新建文档")),
                        );
                        ScrollArea::vertical()
                            .id_salt("native-knowledge-docs")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if docs.is_empty() {
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.add_space(8.0);
                                        ui.label(
                                            RichText::new(crate::i18n::tr("还没有文档"))
                                                .font(
                                                    danmo_ui::theme(ui.ctx())
                                                        .font_id(TextRole::Caption),
                                                )
                                                .color(theme.palette.label_tertiary),
                                        );
                                    });
                                }
                                if creating_doc {
                                    list_row(
                                        ui,
                                        theme,
                                        true,
                                        "+",
                                        new_doc_title.as_str(),
                                        "",
                                        None,
                                    );
                                }
                                for doc in &docs {
                                    let active = doc_id.as_deref() == Some(doc.id.as_str());
                                    let doc_initial = doc
                                        .title
                                        .trim()
                                        .chars()
                                        .next()
                                        .map(|ch| ch.to_uppercase().to_string())
                                        .unwrap_or_else(|| "?".to_owned());
                                    if list_row(
                                        ui,
                                        theme,
                                        active,
                                        doc_initial.as_str(),
                                        doc.title.as_str(),
                                        "",
                                        None,
                                    )
                                    .clicked()
                                    {
                                        select_doc = Some(doc.id.clone());
                                    }
                                }
                            });
                    },
                    |ui| self.detail(ui, ctx),
                );
            },
        );
        if refresh {
            self.bases.reset();
            self.docs.reset();
            self.doc.reset();
        }
        if kb_select != kb.clone().unwrap_or_default() {
            self.kb = Some(kb_select);
            self.docs.reset();
            self.doc.reset();
            self.doc_id = None;
            self.editing = false;
        }
        if new_base {
            self.base_editor = Some((None, String::new(), String::new()));
        }
        if edit_base {
            if let Some(base) = bases.iter().find(|b| Some(&b.id) == self.kb.as_ref()) {
                self.base_editor = Some((
                    Some(base.id.clone()),
                    base.name.clone(),
                    base.description.clone(),
                ));
            }
        }
        if delete_base {
            if bases.len() <= 1 {
                ctx.toasts
                    .warning(ctx.ctx, crate::i18n::tr("至少保留一个知识库"));
            } else {
                self.confirm_delete_base = true;
            }
        }
        if self.confirm_delete_base {
            let mut open = true;
            let kb_id = self.kb.clone();
            let name = bases
                .iter()
                .find(|base| Some(&base.id) == kb_id.as_ref())
                .map(|base| base.name.clone())
                .unwrap_or_default();
            let message = format!("{} {}", crate::i18n::tr("删除该知识库后无法恢复："), name);
            if danmo_ui::widgets::confirm(
                ui.ctx(),
                "native-knowledge-base-delete",
                &mut open,
                crate::i18n::tr("删除知识库"),
                message.as_str(),
                crate::i18n::tr("确认删除"),
                crate::i18n::tr("取消"),
                true,
            ) {
                if let Some(kb) = kb_id {
                    let mut deleted = true;
                    if ctx.network {
                        match ctx.api.delete_base(&kb) {
                            Ok(()) => self.bases.reset(),
                            Err(error) => {
                                ctx.toasts.danger(ctx.ctx, error.as_str());
                                deleted = false;
                            }
                        }
                    } else if let Some(items) = self.bases.value().cloned() {
                        let kept: Vec<KnowledgeBase> =
                            items.into_iter().filter(|b| b.id != kb).collect();
                        self.bases.set(kept);
                    }
                    if deleted {
                        self.kb = None;
                        self.docs.reset();
                        self.doc.reset();
                        self.doc_id = None;
                        self.editing = false;
                        ctx.toasts.success(ctx.ctx, crate::i18n::tr("已删除"));
                    }
                }
                self.confirm_delete_base = false;
            } else if !open {
                self.confirm_delete_base = false;
            }
        }
        if new_doc {
            self.doc_id = None;
            self.editing = true;
            self.edit_title = String::new();
            self.edit_content = String::new();
        }
        if let Some(id) = select_doc {
            self.doc_id = Some(id);
            self.doc.reset();
            self.editing = false;
        }
        self.base_dialog(ui, ctx);
        back.get()
    }

    fn detail(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) {
        let theme = ctx.theme;
        if self.editing {
            let mut save = false;
            let mut cancel = false;
            let editing_title = if self.edit_title.trim().is_empty() {
                crate::i18n::tr("新建文档").to_owned()
            } else {
                self.edit_title.trim().to_owned()
            };
            let avatar = editing_title
                .chars()
                .next()
                .map(|ch| ch.to_uppercase().to_string())
                .unwrap_or_else(|| "?".to_owned());
            detail_header(
                ui,
                theme,
                avatar.as_str(),
                editing_title.as_str(),
                |ui| {
                    if self.doc_id.is_some() {
                        Badge::new(crate::i18n::tr("编辑中"))
                            .bordered(false)
                            .show(ui);
                    }
                },
                |_| {},
            );
            ScrollArea::vertical()
                .id_salt("native-knowledge-edit")
                .auto_shrink([false, false])
                .max_height(ui.available_height() - 64.0)
                .show(ui, |ui| {
                    section(ui, theme, crate::i18n::tr("文档"), "", |ui| {
                        field(ui, theme, crate::i18n::tr("标题"), "", |ui| {
                            TextInput::new(&mut self.edit_title)
                                .accessible_name(crate::i18n::tr("标题"))
                                .show(ui);
                        });
                        ui.add_space(12.0);
                        field(ui, theme, "Markdown", "", |ui| {
                            TextInput::new(&mut self.edit_content)
                                .accessible_name("Markdown")
                                .multiline(18)
                                .show(ui);
                        });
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
                    if Button::new(crate::i18n::tr("取消")).show(ui).clicked() {
                        cancel = true;
                    }
                },
            );
            if save {
                self.save_current(ctx);
            }
            if cancel {
                self.editing = false;
            }
            return;
        }
        let Some(doc) = self.doc.value().cloned() else {
            detail_empty(ui, theme, Icon::FileText, crate::i18n::tr("选择或新建文档"));
            if self.kb.is_some() {
                ui.add_space(10.0);
                ui.vertical_centered(|ui| {
                    if Button::primary(crate::i18n::tr("新建文档"))
                        .show(ui)
                        .clicked()
                    {
                        self.doc_id = None;
                        self.editing = true;
                        self.edit_title.clear();
                        self.edit_content.clear();
                    }
                });
            }
            return;
        };
        let mut edit = false;
        let mut delete = false;
        let doc_avatar = doc
            .title
            .trim()
            .chars()
            .next()
            .map(|ch| ch.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_owned());
        detail_header(
            ui,
            theme,
            doc_avatar.as_str(),
            doc.title.as_str(),
            |ui| {
                Badge::new(doc.id.as_str()).bordered(false).show(ui);
            },
            |_| {},
        );

        let needs_rebuild = self
            .doc_cache
            .as_ref()
            .is_none_or(|(id, content, _)| id != &doc.id || content != &doc.content);
        if needs_rebuild {
            self.doc_cache = Some((
                doc.id.clone(),
                doc.content.clone(),
                MarkdownView::new(doc.content.clone()).selectable(true),
            ));
        }
        let (_, _, markdown) = self.doc_cache.as_mut().unwrap();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let controls_width = 252.0;
            let field_width = (ui.available_width() - controls_width).max(120.0);
            TextInput::new(&mut self.doc_query)
                .accessible_name(crate::i18n::tr("文内搜索"))
                .placeholder(crate::i18n::tr("文内搜索"))
                .icon(Icon::Search)
                .clearable(false)
                .width(field_width)
                .show(ui);
            // Counted after the field, so the badge reflects what was just typed.
            markdown.set_search(self.doc_query.clone());
            let hits = markdown.search_hits();
            if let Some(index) = self.heading_request.take() {
                markdown.scroll_to_heading(index);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if crate::widgets::row_action(Icon::ArrowDown, crate::i18n::tr("下一处"))
                    .enabled(hits > 0)
                    .show(ui)
                    .clicked()
                {
                    markdown.search_next();
                }
                if crate::widgets::row_action(Icon::ArrowUp, crate::i18n::tr("上一处"))
                    .enabled(hits > 0)
                    .show(ui)
                    .clicked()
                {
                    markdown.search_prev();
                }
                Badge::new(format!("{hits} {}", crate::i18n::tr("处匹配")))
                    .bordered(false)
                    .show(ui);
            });
        });
        ui.add_space(10.0);

        let toc: Vec<(usize, String, usize)> = markdown
            .toc()
            .iter()
            .enumerate()
            .map(|(index, entry)| (index, entry.title.clone(), entry.level as usize))
            .collect();
        if !toc.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(crate::i18n::tr("章节"))
                        .font(danmo_ui::theme(ui.ctx()).font_id(TextRole::Caption))
                        .color(theme.palette.label_tertiary),
                );
                for (index, title, level) in &toc {
                    let label = format!("{}{}", "· ".repeat(level.saturating_sub(1)), title);
                    if Button::new(label.as_str())
                        .variant(ButtonVariant::Ghost)
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                    {
                        self.heading_request = Some(*index);
                    }
                }
            });
            ui.add_space(8.0);
        }
        section(ui, theme, "", "", |ui| {
            ScrollArea::vertical()
                .id_salt("native-knowledge-doc")
                .auto_shrink([false, false])
                // Reserve room for the fixed footer below the reader.
                .max_height((ui.available_height() - 64.0).max(120.0))
                .show(ui, |ui| {
                    markdown.show(ui);
                });
        });
        bottom_bar(ui, theme, None, |ui| {
            if Button::primary(crate::i18n::tr("编辑"))
                .icon(Icon::TextBox)
                .show(ui)
                .clicked()
            {
                edit = true;
            }
            if Button::danger(crate::i18n::tr("删除文档"))
                .icon(Icon::Trash)
                .show(ui)
                .clicked()
            {
                delete = true;
            }
        });
        if edit {
            self.edit_title = doc.title.clone();
            self.edit_content = doc.content.clone();
            self.editing = true;
        }
        if delete {
            self.confirm_delete_doc = true;
        }
        if self.confirm_delete_doc {
            let mut open = true;
            let message = format!(
                "{} {}",
                crate::i18n::tr("删除该文档后无法恢复："),
                doc.title
            );
            if danmo_ui::widgets::confirm(
                ui.ctx(),
                "native-knowledge-doc-delete",
                &mut open,
                crate::i18n::tr("删除文档"),
                message.as_str(),
                crate::i18n::tr("确认删除"),
                crate::i18n::tr("取消"),
                true,
            ) {
                let mut deleted = true;
                if ctx.network {
                    match ctx.api.delete_doc(&doc.id) {
                        Ok(()) => self.docs.reset(),
                        Err(error) => {
                            ctx.toasts.danger(ctx.ctx, error.as_str());
                            deleted = false;
                        }
                    }
                } else if let Some(items) = self.docs.value().cloned() {
                    let kept: Vec<KnowledgeDoc> =
                        items.into_iter().filter(|d| d.id != doc.id).collect();
                    self.docs.set(kept);
                }
                if deleted {
                    self.doc_id = None;
                    self.doc.reset();
                    ctx.toasts.success(ctx.ctx, crate::i18n::tr("已删除"));
                }
                self.confirm_delete_doc = false;
            } else if !open {
                self.confirm_delete_doc = false;
            }
        }
    }

    /// Save the document being created/edited (⌘S or the footer's 保存).
    pub fn save_current(&mut self, ctx: &mut ModuleCtx) -> bool {
        if !self.editing {
            return false;
        }
        let title = self.edit_title.trim().to_owned();
        if title.is_empty() {
            ctx.toasts
                .warning(ctx.ctx, crate::i18n::tr("请填写文档标题"));
            return false;
        }
        if self.edit_content.trim().is_empty() {
            ctx.toasts
                .warning(ctx.ctx, crate::i18n::tr("请填写文档内容"));
            return false;
        }
        self.edit_title = title.clone();
        let kb = self.kb.clone().unwrap_or_default();
        let editing_id = self.doc_id.clone();
        let creating = editing_id.is_none();
        if ctx.network {
            let result = match &editing_id {
                Some(id) => ctx
                    .api
                    .update_doc(id, &title, &self.edit_content)
                    .map(|()| id.clone()),
                None => ctx.api.create_doc(&kb, &title, &self.edit_content),
            };
            match result {
                Ok(id) => {
                    if creating && !id.is_empty() {
                        self.doc_id = Some(id);
                    }
                }
                Err(error) => {
                    ctx.toasts.danger(ctx.ctx, error.as_str());
                    return false;
                }
            }
            self.docs.reset();
            self.bases.reset();
            self.doc.reset();
        } else {
            let mut kept = self.docs.value().cloned().unwrap_or_default();
            if let Some(doc) = kept
                .iter_mut()
                .find(|doc| Some(&doc.id) == editing_id.as_ref())
            {
                doc.title = title.clone();
                doc.content = self.edit_content.clone();
            } else {
                let id = format!("doc-demo-{}", kept.len() + 1);
                self.doc_id = Some(id.clone());
                kept.push(KnowledgeDoc {
                    id,
                    kb_id: kb,
                    title: title.clone(),
                    content: self.edit_content.clone(),
                    ..Default::default()
                });
            }
            self.docs.set(kept);
        }
        self.editing = false;
        ctx.toasts.success(
            ctx.ctx,
            crate::i18n::tr(if creating { "已创建" } else { "已保存" }),
        );
        true
    }

    fn base_dialog(&mut self, ui: &mut egui::Ui, ctx: &mut ModuleCtx) {
        let Some((id, name, description)) = self.base_editor.as_mut() else {
            return;
        };
        let editing = id.is_some();
        let can_delete = self
            .bases
            .value()
            .map(|bases| bases.len() > 1)
            .unwrap_or(false);
        let egui_ctx = ui.ctx().clone();
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        let mut delete_clicked = false;
        let theme = ctx.theme;
        let dialog_title = if editing {
            crate::i18n::tr("知识库设置")
        } else {
            crate::i18n::tr("新建知识库")
        };
        let submit_label = if editing {
            crate::i18n::tr("保存")
        } else {
            crate::i18n::tr("创建")
        };
        danmo_ui::widgets::Dialog::new("native-kb-editor", dialog_title)
            .width(440.0)
            .show(&egui_ctx, &mut open, |ui| {
                field(ui, theme, crate::i18n::tr("名称"), "", |ui| {
                    TextInput::new(name)
                        .accessible_name(crate::i18n::tr("名称"))
                        .show(ui);
                });
                ui.add_space(10.0);
                field(ui, theme, crate::i18n::tr("描述"), "", |ui| {
                    TextInput::new(description)
                        .accessible_name(crate::i18n::tr("描述"))
                        .multiline(3)
                        .show(ui);
                });
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if editing
                        && can_delete
                        && Button::danger(crate::i18n::tr("删除"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                    {
                        delete_clicked = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if Button::primary(submit_label)
                            .enabled(!name.trim().is_empty())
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
        if cancel || !open {
            self.base_editor = None;
        } else if delete_clicked {
            self.base_editor = None;
            self.confirm_delete_base = true;
        } else if save {
            let (id, name, description) = self.base_editor.take().unwrap();
            let name = name.trim().to_owned();
            if name.is_empty() {
                self.base_editor = Some((id, name, description));
                return;
            }
            if ctx.network {
                match &id {
                    Some(id) => match ctx.api.update_base(id, &name, &description) {
                        Ok(()) => {
                            self.bases.reset();
                            ctx.toasts.success(ctx.ctx, crate::i18n::tr("已保存"));
                        }
                        Err(error) => {
                            ctx.toasts.danger(ctx.ctx, error.as_str());
                            self.base_editor = Some((Some(id.clone()), name, description));
                        }
                    },
                    None => match ctx.api.create_base(&name, &description) {
                        Ok(new_id) => {
                            self.bases.reset();
                            self.kb = if new_id.is_empty() {
                                None
                            } else {
                                Some(new_id)
                            };
                            self.docs.reset();
                            self.doc.reset();
                            self.doc_id = None;
                            self.editing = false;
                            ctx.toasts.success(ctx.ctx, crate::i18n::tr("已创建"));
                        }
                        Err(error) => {
                            ctx.toasts.danger(ctx.ctx, error.as_str());
                            self.base_editor = Some((None, name, description));
                        }
                    },
                }
            } else if let Some(items) = self.bases.value().cloned() {
                let mut kept = items;
                let mut new_id = None;
                match &id {
                    Some(id) => {
                        if let Some(base) = kept.iter_mut().find(|b| &b.id == id) {
                            base.name = name.clone();
                            base.description = description.clone();
                        }
                    }
                    None => {
                        let id = format!("kb-demo-{}", kept.len() + 1);
                        new_id = Some(id.clone());
                        kept.push(KnowledgeBase {
                            id,
                            name: name.clone(),
                            description: description.clone(),
                            ..Default::default()
                        });
                    }
                }
                self.bases.set(kept);
                if let Some(new_id) = new_id {
                    self.kb = Some(new_id);
                    self.docs.set(Vec::new());
                    self.doc.reset();
                    self.doc_id = None;
                    self.editing = false;
                    ctx.toasts.success(ctx.ctx, crate::i18n::tr("已创建"));
                } else {
                    ctx.toasts.success(ctx.ctx, crate::i18n::tr("已保存"));
                }
            }
        }
    }

    fn seed_demo(&mut self) {
        if self.bases.value().is_some() {
            return;
        }
        self.bases.set(vec![
            KnowledgeBase {
                id: "kb-ui-test".to_owned(),
                name: "Web UI 测试".to_owned(),
                description: "开源 UI 自动化路线对比".to_owned(),
                document_count: 1,
                ..Default::default()
            },
            KnowledgeBase {
                id: "kb-runtime".to_owned(),
                name: "运行时手册".to_owned(),
                description: "Turn、沙箱与权限的运行规则".to_owned(),
                document_count: 0,
                ..Default::default()
            },
        ]);
        self.docs.set(vec![KnowledgeDoc {
            id: "doc-ui-landscape".to_owned(),
            kb_id: "kb-ui-test".to_owned(),
            title: "开源 Web UI 自动化路线与选型".to_owned(),
            content: "# 选型\n\n## 结论\n\n- 原生壳复用现有 REST 接口\n".to_owned(),
            ..Default::default()
        }]);
    }
}
