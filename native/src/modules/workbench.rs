//! Plugin-provided workbench catalog and WebView host.

use std::collections::HashMap;

use danmo_ui::egui::{self, RichText};
use danmo_ui::prelude::*;

use super::dto::{Plugin, PluginWorkbench};
use super::{page_shell, Module, ModuleCtx, Remote};
use crate::t;

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgeMessage {
    version: u8,
    #[serde(rename = "type")]
    kind: String,
    text: String,
    #[serde(default)]
    skills: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ComposerInsert {
    pub project_id: String,
    pub text: String,
    pub skills: Vec<String>,
}

#[derive(Clone)]
struct ActiveWorkbench {
    plugin_id: String,
    project_id: String,
    spec: PluginWorkbench,
}

#[derive(Default)]
pub struct WorkbenchModule {
    plugins: Remote<Vec<Plugin>>,
    active: Option<ActiveWorkbench>,
    view: Option<danmo_webview::ExtensionView>,
    composer_requests: Vec<ComposerInsert>,
    icon_assets: HashMap<String, Remote<Vec<u8>>>,
    icon_textures: HashMap<String, egui::TextureHandle>,
}

impl WorkbenchModule {
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &mut ModuleCtx,
        project_id: Option<String>,
    ) -> bool {
        ctx.load(&mut self.plugins, |api| api.get_json("/plugins"));
        if self
            .active
            .as_ref()
            .is_some_and(|active| Some(&active.project_id) != project_id.as_ref())
        {
            self.active = None;
            self.view = None;
        }
        let mut back = false;
        let mut refresh = false;
        let mut launch = None;
        if self.active.is_none() {
            let items = self
                .plugins
                .value()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .flat_map(|plugin| {
                    let plugin_id = plugin.name.clone();
                    plugin
                        .components
                        .workbenches
                        .into_iter()
                        .map(move |spec| (plugin_id.clone(), spec))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            page_shell(
                ui,
                ctx.theme,
                Module::Workbench.icon(),
                t!("工作台"),
                "",
                |ui| {
                    if crate::widgets::page_action(t!("刷新")).show(ui).clicked() {
                        refresh = true;
                    }
                    if crate::widgets::page_back(t!("返回会话")).show(ui).clicked() {
                        back = true;
                    }
                },
                |ui| {
                    if items.is_empty() {
                        super::empty_block(
                            ui,
                            Icon::Grid,
                            "暂无工作台",
                            "安装包含工作台的插件后，会在这里显示。",
                        );
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(16.0, 16.0);
                        for (plugin_id, spec) in items {
                            let title = if spec.name.is_empty() {
                                spec.id.clone()
                            } else {
                                spec.name.clone()
                            };
                            let icon_key = format!("{plugin_id}/{}", spec.id);
                            if !spec.icon.is_empty() {
                                let asset = self.icon_assets.entry(icon_key.clone()).or_default();
                                let icon_plugin = plugin_id.clone();
                                let icon_workbench = spec.id.clone();
                                let icon_path = spec.icon.clone();
                                ctx.load(asset, move |api| {
                                    api.workbench_asset_bytes(
                                        &icon_plugin,
                                        &icon_workbench,
                                        &icon_path,
                                    )
                                });
                                if !self.icon_textures.contains_key(&icon_key) {
                                    if let Some(bytes) = asset.value() {
                                        if let Ok(image) = image::load_from_memory(bytes) {
                                            let image = image.to_rgba8();
                                            let size =
                                                [image.width() as usize, image.height() as usize];
                                            let texture = ctx.ctx.load_texture(
                                                format!("workbench-icon-{icon_key}"),
                                                egui::ColorImage::from_rgba_unmultiplied(
                                                    size,
                                                    image.as_raw(),
                                                ),
                                                egui::TextureOptions::LINEAR,
                                            );
                                            self.icon_textures.insert(icon_key.clone(), texture);
                                        }
                                    }
                                }
                            }
                            let response = launcher_card(
                                ui,
                                title.as_str(),
                                self.icon_textures.get(&icon_key),
                            );
                            if response.clicked() {
                                launch = Some((plugin_id, spec));
                            }
                        }
                    });
                },
            );
        } else {
            let active = self.active.clone().expect("active workbench");
            ui.horizontal(|ui| {
                if crate::widgets::page_back(t!("返回工作台"))
                    .show(ui)
                    .clicked()
                {
                    self.active = None;
                    self.view = None;
                }
                ui.label(RichText::new(&active.spec.name).font(ctx.theme.font_id(TextRole::Title)));
                if crate::widgets::page_action(t!("刷新")).show(ui).clicked() {
                    refresh = true;
                }
            });
            ui.add_space(8.0);
            if refresh || self.view.is_none() {
                self.view = Some(create_view(ctx.api, &active));
            }
            if let Some(view) = &mut self.view {
                let hole = ui.available_rect_before_wrap();
                view.show(ui);
                // Child views sit above egui. Repaint the cleared rect so a
                // hidden view does not reveal the desktop on a transparent window.
                // An error notice leaves the hole unallocated, so leave it alone.
                if ui.available_rect_before_wrap().height() < 8.0 {
                    ui.painter().rect_filled(
                        hole,
                        egui::CornerRadius::ZERO,
                        ctx.theme.palette.bg_page,
                    );
                }
                for raw in view.take_messages() {
                    self.handle_bridge(&active, &raw);
                }
            }
        }
        if refresh && self.active.is_none() {
            self.plugins.reset();
        }
        if let Some((plugin_id, spec)) = launch.take() {
            if let Some(project_id) = project_id {
                let active = ActiveWorkbench {
                    plugin_id,
                    project_id,
                    spec,
                };
                self.view = Some(create_view(ctx.api, &active));
                self.active = Some(active);
            }
        }
        back
    }

    fn handle_bridge(&mut self, active: &ActiveWorkbench, raw: &str) {
        let Ok(message) = serde_json::from_str::<BridgeMessage>(raw) else {
            return;
        };
        let text = message.text.trim();
        if message.version != 1
            || message.kind != "composer.insert"
            || text.is_empty()
            || text.len() > 16_384
        {
            return;
        }
        let skills = message
            .skills
            .into_iter()
            .filter(|skill| active.spec.default_skills.contains(skill))
            .take(4)
            .collect();
        self.composer_requests.push(ComposerInsert {
            project_id: active.project_id.clone(),
            text: text.to_owned(),
            skills,
        });
    }

    pub fn take_composer_requests(&mut self) -> Vec<ComposerInsert> {
        std::mem::take(&mut self.composer_requests)
    }

    pub fn sync(
        &mut self,
        window: &eframe::EmbeddedViews,
        ctx: &egui::Context,
        output: &egui::PlatformOutput,
    ) {
        if let Some(view) = &mut self.view {
            view.sync(window, ctx, output);
        }
    }
}

fn launcher_card(
    ui: &mut egui::Ui,
    title: &str,
    icon: Option<&egui::TextureHandle>,
) -> egui::Response {
    let theme = theme(ui.ctx());
    let size = egui::vec2(112.0, 116.0);
    let inner =
        ui.allocate_ui_with_layout(size, egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.add_space(4.0);
            let (icon_lane, _) =
                ui.allocate_exact_size(egui::vec2(size.x, 64.0), egui::Sense::hover());
            let icon_rect =
                egui::Rect::from_center_size(icon_lane.center(), egui::Vec2::splat(64.0));
            if let Some(texture) = icon {
                ui.painter().image(
                    texture.id(),
                    icon_rect,
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            } else {
                Icon::Apps.paint(
                    ui.painter(),
                    egui::Rect::from_center_size(icon_rect.center(), egui::Vec2::splat(32.0)),
                    theme.palette.accent,
                );
            }
            ui.add_space(10.0);
            ui.add(
                egui::Label::new(
                    RichText::new(title)
                        .font(theme.font_id(TextRole::Nav))
                        .color(theme.palette.label_primary),
                )
                .truncate(),
            );
        });
    let response = ui.interact(
        inner.response.rect,
        ui.make_persistent_id(("workbench-launcher", title)),
        egui::Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title.to_owned()));
    response
}

fn create_view(api: &crate::api::Api, active: &ActiveWorkbench) -> danmo_webview::ExtensionView {
    let url = api.workbench_url(&active.plugin_id, &active.spec.id, &active.spec.entry);
    let project = serde_json::to_string(&active.project_id).unwrap_or_else(|_| "\"\"".into());
    let bootstrap =
        format!("window.__DANMO_WORKBENCH__ = Object.freeze({{ projectId: {project} }});");
    danmo_webview::ExtensionView::new(
        ("plugin-workbench", &active.plugin_id, &active.spec.id),
        url,
        bootstrap,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_is_an_accessible_application_button() {
        use egui_kittest::kittest::Queryable;
        let mut harness = egui_kittest::Harness::builder()
            .with_size([480.0, 240.0])
            .build_ui(|ui| {
                danmo_ui::widgets::fonts::install_system_cjk_fonts(ui.ctx());
                launcher_card(ui, "小说工作台", None);
            });
        harness.run_steps(2);
        assert!(harness
            .query_all_by_role_and_label(egui::Role::Button, "小说工作台")
            .next()
            .is_some());
    }

    #[test]
    fn bridge_accepts_only_typed_composer_insert() {
        let mut module = WorkbenchModule::default();
        let active = ActiveWorkbench {
            plugin_id: "danmo-novel".into(),
            project_id: "project-1".into(),
            spec: PluginWorkbench {
                default_skills: vec!["novel-workbench".into()],
                ..Default::default()
            },
        };
        module.handle_bridge(
            &active,
            r#"{"version":1,"type":"composer.insert","text":"续写本章","skills":["novel-workbench","other"]}"#,
        );
        module.handle_bridge(
            &active,
            r#"{"version":1,"type":"shell.exec","text":"ignored","skills":[]}"#,
        );
        let requests = module.take_composer_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].project_id, "project-1");
        assert_eq!(requests[0].text, "续写本章");
        assert_eq!(requests[0].skills, vec!["novel-workbench"]);
    }
}
