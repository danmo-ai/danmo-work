//! Knowledge (知识库): master-detail base/doc list + Markdown editor.

use danmo_ui::egui::{self, Margin, RichText, ScrollArea};
use danmo_ui::markdown::MarkdownView;
use danmo_ui::prelude::*;

use super::dto::{KnowledgeBase, KnowledgeDoc};
use super::{avatar, bottom_bar, field_label, split_page, truncate, ModuleCtx, Remote};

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
}

impl KnowledgeModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.bases, |api| api.get_json("/knowledge/bases"));
        let bases = self.bases.value().cloned().unwrap_or_default();
        if self.kb.is_none() {
            self.kb = bases.first().map(|b| b.id.clone());
        }
        if let Some(kb) = self.kb.clone() {
            if self.docs.value().is_none() && !self.docs.loading() {
                ctx.load(&mut self.docs, move |api| {
                    api.get_json(&format!("/knowledge/bases/{kb}/docs"))
                });
            }
        }
        let docs = self.docs.value().cloned().unwrap_or_default();
        eprintln!(
            "KNOWLEDGE docs={} kb={:?} doc_id={:?}",
            docs.len(),
            self.kb,
            self.doc_id
        );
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
        let kb = self.kb.clone();
        let doc_id = self.doc_id.clone();
        let mut select_doc: Option<String> = None;
        let mut new_doc = false;
        let mut new_base = false;
        let mut edit_base = false;
        let mut delete_base = false;
        let mut kb_select = kb.clone().unwrap_or_default();
        split_page(
            ui,
            "native-knowledge-split",
            |ui| {
                ui.label(
                    RichText::new(crate::i18n::tr("知识库"))
                        .size(14.0)
                        .strong()
                        .color(ctx.theme.palette.label_primary),
                );
                ui.add_space(8.0);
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
                            .width(170.0)
                            .show(ui);
                    }
                    if IconButton::new(Icon::Plus, "新建知识库")
                        .size(ControlSize::Small)
                        .show(ui)
                        .clicked()
                    {
                        new_base = true;
                    }
                    MenuButton::new(crate::i18n::tr("知识库设置"))
                        .icon(Icon::MoreHorizontal)
                        .icon_only(true)
                        .show(ui, |ui| {
                            if menu_item(ui, "设置", Some(Icon::Sliders), None, true).clicked() {
                                edit_base = true;
                            }
                            if menu_item(ui, "删除", Some(Icon::Trash), None, true).clicked() {
                                delete_base = true;
                            }
                        });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(crate::i18n::tr("文档"))
                            .size(11.0)
                            .color(ctx.theme.palette.label_tertiary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if IconButton::new(Icon::Plus, "新建文档")
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            new_doc = true;
                        }
                    });
                });
                ui.add_space(4.0);
                ScrollArea::vertical()
                    .id_salt("native-knowledge-docs")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for doc in &docs {
                            let active = doc_id.as_deref() == Some(doc.id.as_str());
                            let response = egui::Frame::new()
                                .fill(if active {
                                    ctx.theme.palette.accent_surface
                                } else {
                                    egui::Color32::TRANSPARENT
                                })
                                .corner_radius(egui::CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(6, 5))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        avatar(ui, ctx.theme, &doc.title);
                                        ui.label(
                                            RichText::new(truncate(&doc.title, 20))
                                                .size(12.0)
                                                .color(ctx.theme.palette.label_primary),
                                        );
                                    });
                                })
                                .response
                                .interact(egui::Sense::click());
                            let row_label = doc.title.clone();
                            response.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::Role::Button,
                                    true,
                                    row_label.clone(),
                                )
                            });
                            if response.clicked() {
                                select_doc = Some(doc.id.clone());
                            }
                            ui.add_space(2.0);
                        }
                    });
            },
            |ui| self.detail(ui, ctx),
        );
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
            if let Some(kb) = self.kb.clone() {
                if ctx.network {
                    let _ = ctx.api.delete_base(&kb);
                    self.bases.reset();
                } else if let Some(items) = self.bases.value().cloned() {
                    let kept: Vec<KnowledgeBase> =
                        items.into_iter().filter(|b| b.id != kb).collect();
                    self.bases.set(kept);
                }
                self.kb = None;
                self.docs.reset();
                self.doc.reset();
                self.doc_id = None;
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
    }

    fn detail(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let theme = ctx.theme;
        if self.editing {
            let mut save = false;
            let mut cancel = false;
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                ui.vertical(|ui| {
                    ui.set_max_width(ui.available_width() - 32.0);
                    field_label(ui, theme, crate::i18n::tr("标题"));
                    TextInput::new(&mut self.edit_title)
                        .accessible_name("标题")
                        .show(ui);
                    ui.add_space(10.0);
                    field_label(ui, theme, "Markdown");
                    TextInput::new(&mut self.edit_content)
                        .multiline(18)
                        .show(ui);
                    bottom_bar(ui, theme, "⌘S 保存", |ui| {
                        if Button::primary(crate::i18n::tr("保存")).show(ui).clicked() {
                            save = true;
                        }
                        if Button::new(crate::i18n::tr("取消")).show(ui).clicked() {
                            cancel = true;
                        }
                    });
                });
            });
            if save {
                let kb = self.kb.clone().unwrap_or_default();
                if ctx.network {
                    let _ = ctx
                        .api
                        .create_doc(&kb, &self.edit_title, &self.edit_content);
                    self.docs.reset();
                } else if let Some(items) = self.docs.value().cloned() {
                    let mut kept = items;
                    kept.push(KnowledgeDoc {
                        id: format!("doc-demo-{}", kept.len() + 1),
                        kb_id: kb,
                        title: self.edit_title.clone(),
                        content: self.edit_content.clone(),
                        ..Default::default()
                    });
                    self.docs.set(kept);
                }
                self.editing = false;
            }
            if cancel {
                self.editing = false;
            }
            return;
        }
        let Some(doc) = self.doc.value().cloned() else {
            ui.add_space(80.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(crate::i18n::tr("选择或新建文档"))
                        .size(13.0)
                        .color(theme.palette.label_tertiary),
                );
            });
            return;
        };
        let mut edit = false;
        let mut delete = false;
        ui.add_space(12.0);
        ui.horizontal_top(|ui| {
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.set_max_width(ui.available_width() - 32.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(doc.title.as_str())
                            .size(18.0)
                            .strong()
                            .color(theme.palette.label_primary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if Button::new(crate::i18n::tr("编辑"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            edit = true;
                        }
                        if Button::danger(crate::i18n::tr("删除"))
                            .size(ControlSize::Small)
                            .show(ui)
                            .clicked()
                        {
                            delete = true;
                        }
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    TextInput::new(&mut self.doc_query)
                        .accessible_name("文内搜索")
                        .hint("文内搜索")
                        .icon(Icon::Search)
                        .show(ui);
                });
                ui.add_space(6.0);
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
                markdown.set_search(self.doc_query.clone());
                let hits = markdown.search_hits();
                if let Some(index) = self.heading_request.take() {
                    markdown.scroll_to_heading(index);
                }
                ui.horizontal(|ui| {
                    Badge::new(format!("{hits} 处匹配"))
                        .bordered(false)
                        .show(ui);
                    if Button::new(crate::i18n::tr("上一处"))
                        .size(ControlSize::Small)
                        .enabled(hits > 0)
                        .show(ui)
                        .clicked()
                    {
                        markdown.search_prev();
                    }
                    if Button::new(crate::i18n::tr("下一处"))
                        .size(ControlSize::Small)
                        .enabled(hits > 0)
                        .show(ui)
                        .clicked()
                    {
                        markdown.search_next();
                    }
                });
                ui.add_space(6.0);
                let toc: Vec<(usize, String, usize)> = markdown
                    .toc()
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| (index, entry.title.clone(), entry.level as usize))
                    .collect();
                if !toc.is_empty() {
                    egui::Frame::new()
                        .fill(theme.palette.surface_inset)
                        .corner_radius(egui::CornerRadius::same(theme.radius.button))
                        .inner_margin(Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.set_max_width(320.0);
                            ui.label(
                                RichText::new(crate::i18n::tr("章节"))
                                    .size(11.0)
                                    .color(theme.palette.label_tertiary),
                            );
                            for (index, title, level) in &toc {
                                let label =
                                    format!("{}{}", "  ".repeat(level.saturating_sub(1)), title);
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
                    ui.add_space(6.0);
                }
                ScrollArea::vertical()
                    .id_salt("native-knowledge-doc")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        markdown.show(ui);
                    });
            });
        });
        if edit {
            self.edit_title = doc.title.clone();
            self.edit_content = doc.content.clone();
            self.editing = true;
        }
        if delete {
            if ctx.network {
                let _ = ctx.api.delete_doc(&doc.id);
                self.docs.reset();
            } else if let Some(items) = self.docs.value().cloned() {
                let kept: Vec<KnowledgeDoc> =
                    items.into_iter().filter(|d| d.id != doc.id).collect();
                self.docs.set(kept);
            }
            self.doc_id = None;
            self.doc.reset();
        }
    }

    fn base_dialog(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let Some((_id, name, description)) = self.base_editor.as_mut() else {
            return;
        };
        let egui_ctx = ui.ctx().clone();
        let mut open = true;
        let mut save = false;
        let mut cancel = false;
        danmo_ui::widgets::Dialog::new("native-kb-editor", "知识库")
            .width(440.0)
            .show(&egui_ctx, &mut open, |ui| {
                TextInput::new(name).label("名称").show(ui);
                ui.add_space(6.0);
                TextInput::new(description)
                    .label("描述")
                    .multiline(3)
                    .show(ui);
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if Button::new(crate::i18n::tr("取消")).show(ui).clicked() {
                        cancel = true;
                    }
                    if Button::primary(crate::i18n::tr("保存"))
                        .enabled(!name.trim().is_empty())
                        .show(ui)
                        .clicked()
                    {
                        save = true;
                    }
                });
            });
        if cancel || !open {
            self.base_editor = None;
        } else if save {
            let (id, name, description) = self.base_editor.take().unwrap();
            if ctx.network {
                match &id {
                    Some(id) => {
                        let _ = ctx.api.update_base(id, &name, &description);
                    }
                    None => {
                        let _ = ctx.api.create_base(&name, &description);
                    }
                }
                self.bases.reset();
            } else if let Some(items) = self.bases.value().cloned() {
                let mut kept = items;
                match &id {
                    Some(id) => {
                        if let Some(base) = kept.iter_mut().find(|b| &b.id == id) {
                            base.name = name.clone();
                            base.description = description.clone();
                        }
                    }
                    None => {
                        kept.push(KnowledgeBase {
                            id: format!("kb-demo-{}", kept.len() + 1),
                            name: name.clone(),
                            description: description.clone(),
                            ..Default::default()
                        });
                    }
                }
                self.bases.set(kept);
            }
        }
    }

    fn seed_demo(&mut self) {
        if self.bases.value().is_some() {
            return;
        }
        self.bases.set(vec![KnowledgeBase {
            id: "kb-ui-test".to_owned(),
            name: "Web UI 测试".to_owned(),
            description: "开源 UI 自动化路线对比".to_owned(),
            document_count: 1,
            ..Default::default()
        }]);
        self.docs.set(vec![KnowledgeDoc {
            id: "doc-ui-landscape".to_owned(),
            kb_id: "kb-ui-test".to_owned(),
            title: "开源 Web UI 自动化路线与选型".to_owned(),
            content: "# 选型\n\n## 结论\n\n- 原生壳复用现有 REST 接口\n".to_owned(),
            ..Default::default()
        }]);
    }
}
