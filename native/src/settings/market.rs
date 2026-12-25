//! Market source configuration backed by the product `/config` endpoint.

use std::sync::mpsc::{self, Receiver, Sender};

use danmo_ui::{
    egui::{self, RichText},
    prelude::*,
};
use serde_json::{json, Value};

use crate::{
    modules::{self, ModuleCtx},
    t,
};

pub struct MarketModule {
    config: modules::Remote<Value>,
    form: Option<Value>,
    saving: bool,
    error: Option<String>,
    generation: u64,
    tx: Sender<Result<Value, String>>,
    rx: Receiver<Result<Value, String>>,
}

impl Default for MarketModule {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            config: modules::Remote::new(),
            form: None,
            saving: false,
            error: None,
            generation: 0,
            tx,
            rx,
        }
    }
}

impl MarketModule {
    pub fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.config.reset();
        self.form = None;
        self.saving = false;
        self.error = None;
    }

    pub fn show(&mut self, ui: &mut egui::Ui, module: &mut ModuleCtx<'_>) {
        self.poll(module);
        if let Some(error) = self.config.error().cloned() {
            self.error = Some(error);
        }
        if self.config.value().is_some() && self.form.is_none() {
            self.form = self
                .config
                .value()
                .and_then(|config| config.get("market"))
                .cloned();
        }
        if !module.network && self.form.is_none() {
            self.form = Some(demo_market());
        }
        let mut save =
            ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
        let mut add = false;
        modules::pane_title_action(
            ui,
            module.theme,
            t!("市场"),
            t!("技能、插件与连接器来源及缓存。"),
            |ui| {
                if Button::primary(t!("保存"))
                    .enabled(!self.saving && self.form.is_some())
                    .loading(self.saving)
                    .show(ui)
                    .clicked()
                {
                    save = true;
                }
                if Button::new(t!("添加来源"))
                    .icon(Icon::Plus)
                    .enabled(self.form.is_some())
                    .show(ui)
                    .clicked()
                {
                    add = true;
                }
            },
        );
        if let Some(error) = self.error.clone() {
            Notice::danger(t!("市场配置操作失败"))
                .body(error.as_str())
                .show(ui);
            ui.add_space(12.0);
        }
        let Some(mut form) = self.form.clone() else {
            if self.error.is_none() {
                modules::loading_block(ui);
            }
            return;
        };
        ttl_row(ui, module.theme, &mut form);
        ui.add_space(12.0);
        let mut remove = None;
        modules::section(
            ui,
            module.theme,
            t!("市场来源"),
            t!("按优先级从小到大读取；禁用来源不会参与目录刷新。"),
            |ui| {
                let sources = form
                    .get_mut("sources")
                    .and_then(Value::as_array_mut)
                    .expect("market sources initialized");
                if sources.is_empty() {
                    ui.label(
                        RichText::new(t!("还没有市场来源，点击右上角“添加来源”。"))
                            .font(module.theme.font_id(TextRole::Caption))
                            .color(module.theme.palette.label_tertiary),
                    );
                }
                for (index, source) in sources.iter_mut().enumerate() {
                    source_card(ui, module.theme, source, index, &mut remove);
                    ui.add_space(8.0);
                }
            },
        );
        self.form = Some(form);
        if add {
            self.add_source();
        }
        if let Some(index) = remove {
            if let Some(sources) = self
                .form
                .as_mut()
                .and_then(|form| form.get_mut("sources"))
                .and_then(Value::as_array_mut)
            {
                sources.remove(index);
            }
        }
        if save {
            self.save(module);
        }
    }

    fn add_source(&mut self) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        let Some(sources) = form.get_mut("sources").and_then(Value::as_array_mut) else {
            return;
        };
        let mut index = sources.len() + 1;
        let id = loop {
            let id = format!("source-{index}");
            if !sources
                .iter()
                .any(|source| source.get("id").and_then(Value::as_str) == Some(id.as_str()))
            {
                break id;
            }
            index += 1;
        };
        sources.push(json!({
            "id":id,"name":id,"kind":"git","platform":"github","repo":"",
            "ref":"main","catalogPath":"catalog/index.json","token":"",
            "enabled":true,"priority":(sources.len() as i64 + 1) * 10,
        }));
        self.error = None;
    }

    fn save(&mut self, module: &mut ModuleCtx<'_>) {
        if self.saving {
            return;
        }
        let Some(form) = self.form.clone() else {
            return;
        };
        if let Err(error) = validate(&form) {
            self.error = Some(error);
            return;
        }
        let mut cleaned = form;
        cleaned["cacheTtlHours"] =
            json!(cleaned["cacheTtlHours"].as_i64().unwrap_or(6).clamp(1, 168));
        if let Some(sources) = cleaned.get_mut("sources").and_then(Value::as_array_mut) {
            for source in sources {
                if let Some(object) = source.as_object_mut() {
                    object.remove("hasToken");
                    for key in [
                        "id",
                        "name",
                        "kind",
                        "platform",
                        "repo",
                        "ref",
                        "catalogPath",
                    ] {
                        if let Some(value) = object
                            .get(key)
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .map(str::to_owned)
                        {
                            object.insert(key.into(), json!(value));
                        }
                    }
                    if object
                        .get("token")
                        .and_then(Value::as_str)
                        .is_some_and(|token| token.trim().is_empty())
                    {
                        object.insert("token".into(), json!(""));
                    }
                }
            }
        }
        self.error = None;
        if !module.network {
            self.form = Some(cleaned);
            module
                .toasts
                .success(module.ctx, t!("市场配置已保存（演示数据）"));
            return;
        }
        self.saving = true;
        let api = module.api.clone();
        let tx = self.tx.clone();
        let ctx = module.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(api.put_value("/config", json!({"market":cleaned})));
            ctx.request_repaint();
        });
    }

    fn poll(&mut self, module: &mut ModuleCtx<'_>) {
        module.load(&mut self.config, |api| api.get_json("/config"));
        match self.rx.try_recv() {
            Ok(Ok(config)) => {
                self.saving = false;
                self.form = config.get("market").cloned();
                self.error = None;
                module.toasts.success(module.ctx, t!("市场配置已保存"));
            }
            Ok(Err(error)) => {
                self.saving = false;
                self.error = Some(error);
            }
            _ => {}
        }
    }
}

fn ttl_row(ui: &mut egui::Ui, theme: &Theme, form: &mut Value) {
    modules::section(
        ui,
        theme,
        t!("目录缓存"),
        t!("控制市场目录自动刷新间隔。"),
        |ui| {
            modules::setting_row(ui, theme, t!("缓存时间（小时）"), "", |ui| {
                let mut value = form["cacheTtlHours"].as_i64().unwrap_or(6).clamp(1, 168) as f32;
                if Slider::new(&mut value)
                    .range(1.0, 168.0)
                    .step(1.0)
                    .show(ui)
                    .changed()
                {
                    form["cacheTtlHours"] = json!(value as i64);
                }
            });
        },
    );
}

fn source_card(
    ui: &mut egui::Ui,
    theme: &Theme,
    source: &mut Value,
    index: usize,
    remove: &mut Option<usize>,
) {
    modules::section(ui, theme, "", "", |ui| {
        ui.horizontal(|ui| {
            let name = source
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(t!("未命名来源"));
            ui.add(egui::Label::new(RichText::new(name).strong()).truncate());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if Button::danger(t!("移除来源"))
                    .size(ControlSize::Small)
                    .show(ui)
                    .clicked()
                {
                    *remove = Some(index);
                }
                let mut enabled = source["enabled"].as_bool().unwrap_or(false);
                if Switch::new(&mut enabled, t!("启用来源")).show(ui).changed() {
                    source["enabled"] = json!(enabled);
                }
            });
        });
        ui.add_space(8.0);
        ui.columns(2, |columns| {
            source_text(
                &mut columns[0],
                theme,
                t!("来源 ID"),
                source,
                "id",
                "official-github",
                false,
            );
            source_text(
                &mut columns[1],
                theme,
                t!("显示名称"),
                source,
                "name",
                "Official",
                false,
            );
        });
        ui.add_space(8.0);
        ui.columns(2, |columns| {
            source_select(
                &mut columns[0],
                theme,
                t!("类型"),
                source,
                "kind",
                &[
                    ("git", "Git"),
                    ("clawhub", "ClawHub"),
                    ("techleads", "Tech Leads Club"),
                ],
            );
            let mut priority = source["priority"].as_i64().unwrap_or(50) as f32;
            modules::field(&mut columns[1], theme, t!("优先级"), "", |ui| {
                if Slider::new(&mut priority)
                    .range(0.0, 1000.0)
                    .step(1.0)
                    .show(ui)
                    .changed()
                {
                    source["priority"] = json!(priority as i64);
                }
            });
        });
        let kind = source["kind"].as_str().unwrap_or("git").to_owned();
        if kind == "git" {
            ui.add_space(8.0);
            source_select(
                ui,
                theme,
                t!("平台"),
                source,
                "platform",
                &[
                    ("github", "GitHub"),
                    ("gitee", "Gitee"),
                    ("generic", "Generic Git"),
                    ("local", "Local"),
                ],
            );
        }
        ui.add_space(8.0);
        let repo_placeholder = match kind.as_str() {
            "clawhub" => "https://clawhub.ai",
            "techleads" => "@tech-leads-club/skills-catalog",
            _ => "https://github.com/owner/catalog",
        };
        source_text(
            ui,
            theme,
            t!("仓库 / 包 / 地址"),
            source,
            "repo",
            repo_placeholder,
            false,
        );
        if kind == "git" || kind == "techleads" {
            ui.add_space(8.0);
            source_text(
                ui,
                theme,
                if kind == "git" {
                    t!("Ref")
                } else {
                    t!("NPM 版本")
                },
                source,
                "ref",
                if kind == "git" { "main" } else { "latest" },
                false,
            );
        }
        if kind == "git" {
            ui.add_space(8.0);
            source_text(
                ui,
                theme,
                t!("Catalog 路径"),
                source,
                "catalogPath",
                "catalog/index.json",
                false,
            );
        }
        ui.add_space(8.0);
        let token_hint = if source["hasToken"].as_bool().unwrap_or(false) {
            t!("留空保留已保存的 Token")
        } else {
            t!("可选访问 Token")
        };
        source_text(ui, theme, "Token", source, "token", token_hint, true);
    });
}

fn source_text(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    source: &mut Value,
    key: &str,
    placeholder: &str,
    password: bool,
) {
    modules::field(ui, theme, label, "", |ui| {
        let mut value = source
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if TextInput::new(&mut value)
            .accessible_name(label)
            .placeholder(placeholder)
            .password(password)
            .mono(key == "id" || key == "repo")
            .show(ui)
            .changed()
        {
            source[key] = json!(value);
        }
    });
}
fn source_select(
    ui: &mut egui::Ui,
    theme: &Theme,
    label: &str,
    source: &mut Value,
    key: &str,
    options: &[(&str, &str)],
) {
    modules::field(ui, theme, label, "", |ui| {
        let mut selected = source
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let options = options
            .iter()
            .map(|(id, label)| (id.to_string(), *label))
            .collect::<Vec<_>>();
        if Select::new(label, &mut selected, &options)
            .width(ui.available_width())
            .show(ui)
            .changed()
        {
            source[key] = json!(selected);
        }
    });
}

fn validate(form: &Value) -> Result<(), String> {
    let sources = form
        .get("sources")
        .and_then(Value::as_array)
        .ok_or_else(|| t!("市场来源格式错误。").to_owned())?;
    let mut ids = std::collections::HashSet::new();
    for source in sources {
        let id = source
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if id.is_empty() {
            return Err(t!("来源 ID 不能为空。").into());
        }
        if !ids.insert(id) {
            return Err(crate::i18n::fill(
                t!("来源 ID 重复：{id}"),
                &[("id", id.to_owned())],
            ));
        }
        let kind = source.get("kind").and_then(Value::as_str).unwrap_or("git");
        let repo = source
            .get("repo")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if repo.is_empty() && kind == "git" {
            return Err(crate::i18n::fill(
                t!("来源 {id} 需要仓库地址。"),
                &[("id", id.to_owned())],
            ));
        }
    }
    Ok(())
}

fn demo_market() -> Value {
    json!({"cacheTtlHours":6,"sources":[{
        "id":"danmo-curated","name":"Danmo 精选","kind":"git","platform":"github",
        "repo":"https://github.com/danmo-ai/dq-market","ref":"main",
        "catalogPath":"catalog/index.json","token":"","hasToken":false,"enabled":true,"priority":10
    }]})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_source_identity_and_git_repo() {
        assert!(validate(&json!({"sources":[]})).is_ok());
        assert!(validate(&json!({"sources":[{"id":"","kind":"git"}]})).is_err());
        assert!(validate(&json!({"sources":[{"id":"x","kind":"git","repo":""}]})).is_err());
        assert!(validate(&json!({"sources":[{"id":"x","kind":"clawhub","repo":""}]})).is_ok());
    }
}
