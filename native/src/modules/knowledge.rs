//! Knowledge module: bases, docs and Markdown reading (`/knowledge/*`).

use crate::t;
use danmo_ui::egui::{self, Margin, RichText, ScrollArea};
use danmo_ui::markdown::MarkdownView;
use danmo_ui::prelude::*;

use super::dto::{KnowledgeBase, KnowledgeDoc};
use super::{empty_block, error_block, loading_block, ModuleCtx, Remote};

#[derive(Default)]
pub struct KnowledgeModule {
    bases: Remote<Vec<KnowledgeBase>>,
    docs: Remote<Vec<KnowledgeDoc>>,
    doc: Remote<KnowledgeDoc>,
    kb: Option<KnowledgeBase>,
    doc_id: Option<String>,
    base_editor: Option<(Option<String>, String, String)>,
    base_delete: Option<String>,
    doc_editor: Option<(Option<String>, String, String)>,
    doc_delete: Option<String>,
    filter: String,
    doc_query: String,
    heading_request: Option<usize>,
    doc_cache: Option<(String, String, danmo_ui::markdown::MarkdownView)>,
}

impl KnowledgeModule {
    pub fn ui(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let title = if let Some(doc) = self.doc.value().map(|doc| doc.title.clone()) {
            doc
        } else if self.doc_id.is_some() {
            "文档".to_owned()
        } else if let Some(kb) = &self.kb {
            kb.name.clone()
        } else {
            "知识库".to_owned()
        };
        let subtitle = if self.doc_id.is_some() {
            "Markdown 只读预览"
        } else if self.kb.is_some() {
            "文档列表来自 GET /knowledge/bases/:id/docs"
        } else {
            "知识库列表来自 GET /knowledge/bases"
        };
        let mut back = false;
        ui.horizontal(|ui| {
            if (self.doc_id.is_some() || self.kb.is_some())
                && IconButton::new(Icon::ChevronLeft, "返回")
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
            {
                back = true;
            }
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(title)
                        .size(22.0)
                        .strong()
                        .color(ctx.theme.palette.label_primary),
                );
                ui.label(
                    RichText::new(subtitle)
                        .size(12.0)
                        .color(ctx.theme.palette.label_tertiary),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if IconButton::new(Icon::Refresh, "刷新列表")
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    self.bases.reset();
                    self.docs.reset();
                    self.doc.reset();
                }
            });
        });
        ui.add_space(12.0);

        if back {
            if self.doc_id.take().is_some() {
                self.doc.reset();
            } else {
                self.kb = None;
                self.docs.reset();
            }
        }

        if !ctx.network {
            self.seed_demo();
        }
        ctx.load(&mut self.bases, |api| api.get_json("/knowledge/bases"));
        if let Some(kb) = &self.kb {
            let kb_id = kb.id.clone();
            if self.docs.value().is_none() && !self.docs.loading() {
                ctx.load(&mut self.docs, move |api| {
                    api.get_json(&format!("/knowledge/bases/{kb_id}/docs"))
                });
            }
        }
        if let Some(doc_id) = &self.doc_id {
            let doc_id = doc_id.clone();
            if self.doc.value().is_none() && !self.doc.loading() {
                ctx.load(&mut self.doc, move |api| {
                    api.get_json(&format!("/knowledge/docs/{doc_id}"))
                });
            }
        }

        ScrollArea::vertical()
            .id_salt("native-knowledge-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.doc_id.is_some() {
                    self.doc_view(ui, ctx);
                } else if self.kb.is_some() {
                    self.doc_list(ui, ctx);
                } else {
                    self.base_list(ui, ctx);
                }
            });
        self.editors(ui, ctx);
    }

    fn editors(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let egui_ctx = ui.ctx().clone();
        if let Some((_id, name, description)) = self.base_editor.as_mut() {
            let mut open = true;
            let mut save = false;
            let mut cancel = false;
            danmo_ui::widgets::Dialog::new("native-kb-editor", "知识库")
                .width(440.0)
                .show(&egui_ctx, &mut open, |ui| {
                    TextInput::new(name).label(t!("名称")).show(ui);
                    ui.add_space(6.0);
                    TextInput::new(description)
                        .label(t!("描述"))
                        .multiline(3)
                        .show(ui);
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
                            if let Some(item) = kept.iter_mut().find(|b| &b.id == id) {
                                item.name = name.clone();
                                item.description = description.clone();
                            }
                        }
                        None => kept.push(KnowledgeBase {
                            id: format!("kb-demo-{}", kept.len() + 1),
                            name: name.clone(),
                            description: description.clone(),
                            ..Default::default()
                        }),
                    }
                    self.bases.set(kept);
                }
            }
        }
        if let Some((_id, title, content)) = self.doc_editor.as_mut() {
            let mut open = true;
            let mut save = false;
            let mut cancel = false;
            danmo_ui::widgets::Dialog::new("native-doc-editor", "文档")
                .width(640.0)
                .show(&egui_ctx, &mut open, |ui| {
                    TextInput::new(title).label(t!("标题")).show(ui);
                    ui.add_space(6.0);
                    TextInput::new(content)
                        .label("Markdown")
                        .multiline(12)
                        .show(ui);
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if Button::new(t!("取消")).show(ui).clicked() {
                            cancel = true;
                        }
                        if Button::primary(t!("保存"))
                            .enabled(!title.trim().is_empty())
                            .show(ui)
                            .clicked()
                        {
                            save = true;
                        }
                    });
                });
            if cancel || !open {
                self.doc_editor = None;
            } else if save {
                let (id, title, content) = self.doc_editor.take().unwrap();
                let kb_id = self.kb.as_ref().map(|kb| kb.id.clone()).unwrap_or_default();
                if ctx.network {
                    match &id {
                        Some(id) => {
                            let _ = ctx.api.update_doc(id, &title, &content);
                        }
                        None => {
                            let _ = ctx.api.create_doc(&kb_id, &title, &content);
                        }
                    }
                    self.docs.reset();
                    self.doc.reset();
                } else {
                    if let Some(items) = self.docs.value().cloned() {
                        let mut kept = items;
                        match &id {
                            Some(id) => {
                                if let Some(item) = kept.iter_mut().find(|d| &d.id == id) {
                                    item.title = title.clone();
                                    item.content = content.clone();
                                }
                            }
                            None => kept.push(KnowledgeDoc {
                                id: format!("doc-demo-{}", kept.len() + 1),
                                kb_id: kb_id.clone(),
                                title: title.clone(),
                                content: content.clone(),
                                ..Default::default()
                            }),
                        }
                        self.docs.set(kept);
                    }
                    if let Some(id) = &id {
                        self.doc.set(KnowledgeDoc {
                            id: id.clone(),
                            kb_id,
                            title,
                            content,
                            ..Default::default()
                        });
                    }
                }
            }
        }
    }

    fn base_list(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let theme = ctx.theme;
        if let Some(error) = self.bases.error().cloned() {
            error_block(ui, error.as_str());
            return;
        }
        let Some(bases) = self.bases.value().cloned() else {
            if self.bases.loading() {
                loading_block(ui);
            }
            return;
        };
        ui.horizontal(|ui| {
            if Button::new(t!("新建知识库"))
                .icon(Icon::Plus)
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                self.base_editor = Some((None, String::new(), String::new()));
            }
            TextInput::new(&mut self.filter)
                .hint("搜索知识库")
                .icon(Icon::Search)
                .show(ui);
        });
        ui.add_space(8.0);
        let filter = self.filter.trim().to_lowercase();
        let bases: Vec<KnowledgeBase> = bases
            .into_iter()
            .filter(|base| {
                filter.is_empty()
                    || base.name.to_lowercase().contains(&filter)
                    || base.description.to_lowercase().contains(&filter)
            })
            .collect();
        if bases.is_empty() {
            empty_block(
                ui,
                Icon::FileText,
                "还没有知识库",
                "点击「新建知识库」创建第一个。",
            );
            return;
        }
        for base in bases {
            let response = egui::Frame::new()
                .fill(theme.palette.surface_inset)
                .corner_radius(egui::CornerRadius::same(theme.radius.card))
                .inner_margin(egui::Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(base.name.as_str())
                                .size(13.0)
                                .strong()
                                .color(theme.palette.label_primary),
                        );
                        Badge::new(format!("{} 篇", base.document_count))
                            .tone(Tone::Accent)
                            .bordered(false)
                            .show(ui);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            Icon::ChevronRight.paint(
                                ui.painter(),
                                egui::Rect::from_min_size(ui.cursor().min, egui::Vec2::splat(12.0)),
                                theme.palette.label_quaternary,
                            );
                        });
                    });
                    if !base.description.is_empty() {
                        ui.label(
                            RichText::new(base.description.as_str())
                                .size(11.0)
                                .color(theme.palette.label_tertiary),
                        );
                    }
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(base.id.as_str())
                                .size(10.0)
                                .color(theme.palette.label_quaternary),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if IconButton::new(Icon::Trash, t!("删除知识库"))
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                self.base_delete = Some(base.id.clone());
                            }
                            if IconButton::new(Icon::Code, t!("编辑知识库"))
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                self.base_editor = Some((
                                    Some(base.id.clone()),
                                    base.name.clone(),
                                    base.description.clone(),
                                ));
                            }
                        });
                    });
                    if self.base_delete.as_deref() == Some(base.id.as_str()) {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("删除知识库及其文档？")
                                    .size(11.0)
                                    .color(theme.palette.label_secondary),
                            );
                            if Button::new(t!("取消"))
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                self.base_delete = None;
                            }
                            if Button::danger(t!("删除"))
                                .size(ControlSize::Small)
                                .show(ui)
                                .clicked()
                            {
                                self.base_delete = None;
                                if ctx.network {
                                    let _ = ctx.api.delete_base(&base.id);
                                    self.bases.reset();
                                } else if let Some(items) = self.bases.value().cloned() {
                                    let kept: Vec<KnowledgeBase> =
                                        items.into_iter().filter(|b| b.id != base.id).collect();
                                    self.bases.set(kept);
                                }
                            }
                        });
                    }
                })
                .response
                .interact(egui::Sense::click());
            if response.clicked() {
                self.kb = Some(base.clone());
                self.docs.reset();
                self.doc.reset();
                self.doc_id = None;
                if !ctx.network {
                    self.docs.set(demo_docs(base.id.as_str()));
                }
            }
            ui.add_space(8.0);
        }
    }

    fn doc_list(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let theme = ctx.theme;
        if let Some(error) = self.docs.error().cloned() {
            error_block(ui, error.as_str());
            return;
        }
        let Some(docs) = self.docs.value().cloned() else {
            if self.docs.loading() {
                loading_block(ui);
            } else {
                empty_block(ui, Icon::FileText, "还没有文档", "刷新后重试。");
            }
            return;
        };
        ui.horizontal(|ui| {
            if Button::new(t!("新建文档"))
                .icon(Icon::Plus)
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                self.doc_editor = Some((None, String::new(), String::new()));
            }
            TextInput::new(&mut self.filter)
                .hint("搜索文档")
                .icon(Icon::Search)
                .show(ui);
        });
        ui.add_space(8.0);
        let filter = self.filter.trim().to_lowercase();
        let docs: Vec<KnowledgeDoc> = docs
            .into_iter()
            .filter(|doc| filter.is_empty() || doc.title.to_lowercase().contains(&filter))
            .collect();
        if docs.is_empty() {
            empty_block(
                ui,
                Icon::FileText,
                "这个知识库还没有文档",
                "点击「新建文档」写入第一篇 Markdown。",
            );
            return;
        }
        for doc in docs {
            let response = egui::Frame::new()
                .fill(theme.palette.surface_inset)
                .corner_radius(egui::CornerRadius::same(theme.radius.button))
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(doc.title.as_str())
                                .size(12.0)
                                .color(theme.palette.label_primary),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(doc.path.as_str())
                                    .size(10.0)
                                    .color(theme.palette.label_quaternary),
                            );
                        });
                    });
                })
                .response
                .interact(egui::Sense::click());
            if response.clicked() {
                self.doc_id = Some(doc.id.clone());
                self.doc.reset();
                if !ctx.network {
                    self.doc.set(demo_doc(doc.id.as_str(), doc.title.as_str()));
                }
            }
            ui.add_space(6.0);
        }
    }

    fn doc_view(&mut self, ui: &mut egui::Ui, ctx: &ModuleCtx) {
        let theme = ctx.theme;
        if let Some(error) = self.doc.error().cloned() {
            error_block(ui, error.as_str());
            return;
        }
        let Some(doc) = self.doc.value().cloned() else {
            if self.doc.loading() {
                loading_block(ui);
            } else {
                empty_block(ui, Icon::FileText, "还没有选择文档", "返回列表再选一篇。");
            }
            return;
        };
        ui.horizontal_wrapped(|ui| {
            Badge::new(doc.kb_id.as_str()).bordered(false).show(ui);
            if !doc.path.is_empty() {
                ui.label(
                    RichText::new(doc.path.as_str())
                        .size(11.0)
                        .color(theme.palette.label_quaternary),
                );
            }
            if Button::new(t!("编辑文档"))
                .icon(Icon::Code)
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                self.doc_editor =
                    Some((Some(doc.id.clone()), doc.title.clone(), doc.content.clone()));
            }
            if IconButton::new(Icon::Trash, t!("删除文档"))
                .size(ControlSize::Small)
                .show(ui)
                .clicked()
            {
                self.doc_delete = Some(doc.id.clone());
            }
        });
        if self.doc_delete.as_deref() == Some(doc.id.as_str()) {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("删除该文档？")
                        .size(11.0)
                        .color(theme.palette.label_secondary),
                );
                if Button::new(t!("取消"))
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    self.doc_delete = None;
                }
                if Button::danger(t!("删除"))
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    self.doc_delete = None;
                    if ctx.network {
                        let _ = ctx.api.delete_doc(&doc.id);
                        self.docs.reset();
                        self.doc.reset();
                        self.doc_id = None;
                    } else {
                        if let Some(items) = self.docs.value().cloned() {
                            let kept: Vec<KnowledgeDoc> =
                                items.into_iter().filter(|d| d.id != doc.id).collect();
                            self.docs.set(kept);
                        }
                        self.doc_id = None;
                        self.doc.reset();
                    }
                }
            });
        }
        ui.add_space(8.0);
        if doc.content.trim().is_empty() {
            empty_block(
                ui,
                Icon::FileText,
                "文档是空的",
                "在 Web 中编辑内容后再刷新。",
            );
            return;
        }
        ui.horizontal(|ui| {
            TextInput::new(&mut self.doc_query)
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
            if Button::new("上一处")
                .size(ControlSize::Small)
                .enabled(hits > 0)
                .show(ui)
                .clicked()
            {
                markdown.search_prev();
            }
            if Button::new("下一处")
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
                        RichText::new("章节")
                            .size(11.0)
                            .color(theme.palette.label_tertiary),
                    );
                    for (index, title, level) in &toc {
                        let label = format!("{}{}", "  ".repeat(level.saturating_sub(1)), title);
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
        markdown.show(ui);
    }

    fn seed_demo(&mut self) {
        if self.bases.value().is_some() {
            return;
        }
        self.bases.set(vec![
            KnowledgeBase {
                id: "kb-ui-test".to_owned(),
                name: "Web UI 测试".to_owned(),
                description: "开源 UI 自动化路线对比与本专家选型；断言/Oracle 规则。".to_owned(),
                document_count: 2,
                ..Default::default()
            },
            KnowledgeBase {
                id: "kb-office-ir".to_owned(),
                name: "Office IR 与 Stage 格式".to_owned(),
                description: "Danmo File Stage 文件路由与 Univer IR。".to_owned(),
                document_count: 4,
                ..Default::default()
            },
        ]);
    }
}

fn demo_docs(kb_id: &str) -> Vec<KnowledgeDoc> {
    match kb_id {
        "kb-ui-test" => vec![
            KnowledgeDoc {
                id: "doc-ui-landscape".to_owned(),
                kb_id: kb_id.to_owned(),
                title: "开源 Web UI 自动化路线与选型".to_owned(),
                path: "kb-ui-test/01-landscape.md".to_owned(),
                ..Default::default()
            },
            KnowledgeDoc {
                id: "doc-ui-oracle".to_owned(),
                kb_id: kb_id.to_owned(),
                title: "Oracle：如何判定 PASS / FAIL".to_owned(),
                path: "kb-ui-test/02-oracle.md".to_owned(),
                ..Default::default()
            },
        ],
        _ => vec![KnowledgeDoc {
            id: "doc-office-ir".to_owned(),
            kb_id: kb_id.to_owned(),
            title: "Danmo File Stage 文件路由".to_owned(),
            path: "kb-office-ir/01-routing.md".to_owned(),
            ..Default::default()
        }],
    }
}

fn demo_doc(id: &str, title: &str) -> KnowledgeDoc {
    KnowledgeDoc {
        id: id.to_owned(),
        title: title.to_owned(),
        content: format!(
            "# {title}\n\n## 结论\n\n- 原生壳复用现有 REST 接口\n- 只读优先，写入后续补齐\n- 迁移以原版信息架构为准\n"
        ),
        ..Default::default()
    }
}
